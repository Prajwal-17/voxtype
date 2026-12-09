package com.voxtype.nativebridge

import android.content.Context
import kotlinx.coroutines.*
import kotlinx.coroutines.sync.Mutex
import org.json.JSONObject
import okhttp3.HttpUrl.Companion.toHttpUrl
import kotlinx.coroutines.sync.withLock
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody

/** Account-scoped upload and restore. Local rows are an offline cache, never the only archive. */
object TranscriptUploads {
  private val lock = Mutex()
  private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
  private var lastAccount: Triple<String, String, String>? = null
  private var lastSyncAt = 0L
  @Volatile var syncing = false; private set
  @Volatile var error = ""; private set
  fun request(context: Context) {
    val app = context.applicationContext
    TranscriptSyncJob.schedule(app)
    scope.launch { try { sync(app) } catch (_: Exception) { /* The persistent job retries. */ } }
  }

  suspend fun sync(context: Context) = lock.withLock {
    val session = NativeSession(context)
    val user = session.userId ?: return@withLock
    val url = session.apiUrl ?: return@withLock
    val bearer = session.token ?: return@withLock
    val account = Triple(user, url, bearer)
    if (lastAccount == account && android.os.SystemClock.elapsedRealtime() - lastSyncAt < 120_000L) return@withLock
    fun sameAccount() = session.userId == user && session.apiUrl == url && session.token == bearer
    syncing = true; error = ""; VoxTypeNativeModule.changed()
    try {
      VoxTypeStore(context).use { store ->
        // A missing cursor requires one complete reconciliation for existing installs.
        // Thereafter only changes after the durable sequence are downloaded.
        val saved = store.historySyncCursor(user, url)
        val initial = saved == null
        var cursor = saved ?: 0L
        val cloudIds = mutableSetOf<String>()
        while (true) {
          currentCoroutineContext().ensureActive()
          if (!sameAccount()) return@withLock
          val endpoint = "$url/v1/dictations/changes".toHttpUrl().newBuilder()
            .addQueryParameter("after", cursor.toString())
            .addQueryParameter("limit", "16")
          val request = Request.Builder().url(endpoint.build()).header("Authorization", "Bearer $bearer").build()
          val page = HttpClients.uploads.newCall(request).execute().use { response ->
            if (!response.isSuccessful) throw java.io.IOException("Cloud history HTTP ${response.code}")
            JSONObject(response.body?.string() ?: throw java.io.IOException("Empty history response"))
          }
          if (!sameAccount()) return@withLock
          val changes = page.getJSONArray("changes")
          var next = cursor
          for (i in 0 until changes.length()) {
            val change = changes.getJSONObject(i)
            val sequence = change.getLong("sequence")
            val id = change.getString("id")
            if (sequence <= next || !change.has("data")) throw java.io.IOException("Invalid history cursor")
            if (initial) {
              if (change.isNull("data")) cloudIds.remove(id) else cloudIds.add(id)
            }
            next = sequence
          }
          val more = page.getBoolean("hasMore")
          if (page.getLong("cursor") != next || (more && next == cursor))
            throw java.io.IOException("Invalid history cursor")
          val completedBaseline = initial && !more
          val checkpoint = if (completedBaseline || (!initial && next != cursor)) next else null
          if (changes.length() > 0 || completedBaseline || checkpoint != null)
            store.applyHistoryChanges(user, url, changes, if (completedBaseline) cloudIds else null, checkpoint)
          cursor = next
          if (!more) break
        }
        if (sameAccount()) {
          sendPending(store, user, url, bearer)
          if (sameAccount()) { lastAccount = account; lastSyncAt = android.os.SystemClock.elapsedRealtime() }
        }
      }
    } catch (failure: Exception) {
      error = "Cloud sync unavailable"; throw failure
    } finally { syncing = false; VoxTypeNativeModule.changed() }
  }


  fun sendPendingAsync(context: Context) {
    val app = context.applicationContext
    scope.launch { sendPending(app) }
  }

  suspend fun sendPending(context: Context) = lock.withLock {
    TranscriptSyncJob.schedule(context)
    val session = NativeSession(context)
    val userId = session.userId ?: return@withLock
    val apiUrl = session.apiUrl ?: return@withLock
    val bearer = session.token ?: return@withLock
    if (session.userId != userId || session.apiUrl != apiUrl) return@withLock
    try {
      VoxTypeStore(context).use { store -> sendPending(store, userId, apiUrl, bearer) }
    } catch (e: Exception) {
      VoxLog.w("transcript queued for cloud retry", e)
    }
  }

  internal suspend fun replaceTranscript(context: Context, id: String, user: String, api: String,
    raw: String, text: String, sameAccount: () -> Boolean) = lock.withLock {
    check(sameAccount()) { "Account changed" }
    VoxTypeStore(context).use { it.replaceTranscript(user,id,raw,text,api) }
  }

  /** Serialize delete with restore/upload so a queued PUT cannot resurrect the record. */
  suspend fun delete(context: Context, id: String, client: OkHttpClient = HttpClients.uploads) {
    val session = NativeSession(context)
    delete(context, id, {
      val bearer = session.token
      val userId = session.userId
      val apiUrl = session.apiUrl
      if (bearer != null && userId != null && apiUrl != null) Triple(userId, apiUrl, bearer) else null
    }, client)
  }

  /** Transport/store boundary; tests supply credentials without an Android Keystore. */
  internal suspend fun delete(
    context: Context,
    id: String,
    currentAccount: () -> Triple<String, String, String>?,
    client: OkHttpClient,
  ) = lock.withLock {
    require(id.length in 1..200 && id.matches(Regex("[A-Za-z0-9-]+"))) { "Invalid transcript ID" }
    val account = requireNotNull(currentAccount()) { "Sign in again" }
    val (userId, apiUrl, bearer) = account
    val request = Request.Builder().url("$apiUrl/v1/dictations/$id").header("Authorization", "Bearer $bearer").delete().build()
    client.newCall(request).execute().use { response ->
      if (!response.isSuccessful && response.code != 404) throw java.io.IOException("Couldn’t delete cloud transcript. Check your connection.")
    }
    if (currentAccount() != account) throw java.io.IOException("Account changed. Try again.")
    VoxTypeStore(context).use { it.delete(userId,id,apiUrl) }
    VoxTypeNativeModule.changed("analytics")
  }

  internal fun sendPending(
    store: VoxTypeStore,
    userId: String,
    apiUrl: String,
    bearer: String,
    client: OkHttpClient = HttpClients.uploads,
  ) {
    store.prepareUploads(userId, apiUrl)
    var uploaded = false
    try { for (item in store.pendingUploads(userId, apiUrl)) {
      val request = Request.Builder().url("$apiUrl/v1/dictations/${item.id}")
        .header("Authorization", "Bearer $bearer")
        .put(item.payload.toString().toRequestBody("application/json".toMediaType())).build()
      client.newCall(request).execute().use { response ->
        if (!response.isSuccessful) throw java.io.IOException("Transcript upload HTTP ${response.code}")
        store.acknowledgeUpload(item); uploaded = true
      }
    } } finally { if (uploaded) VoxTypeNativeModule.changed("analytics") }
  }
}
