package com.voxtype.nativebridge

import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import java.io.File
import java.util.UUID
import org.json.JSONObject
import org.json.JSONArray

/** Account-scoped offline cache; synchronization restores cloud rows and retries pending uploads. */
class VoxTypeStore(
  private val context: Context,
  private val readSql: (String) -> String = { name -> context.assets.open(name).bufferedReader().use { it.readText() } },
  private val onChanged: () -> Unit = { VoxTypeNativeModule.changed("history") },
) : SQLiteOpenHelper(context, DB_NAME, null, DB_VERSION), java.io.Closeable {
  companion object {
    private const val DB_NAME = "voxtype.db"
    private const val DB_VERSION = 3
    private const val KEY_BUBBLE = "bubble_enabled"
    private const val KEY_CLEANUP = "cleanup_enabled"
    const val AUDIO_LIMIT = 10
    val VALID_DELIVERIES = listOf("saved", "copied", "pasted")
  }

  override fun onCreate(db: SQLiteDatabase) {
    executeAsset(db, "voxtype_schema.sql")
  }
  override fun onUpgrade(db: SQLiteDatabase, oldVersion: Int, newVersion: Int) {
    if (oldVersion < 2) executeAsset(db, "voxtype_upgrade_2.sql")
    if (oldVersion < 3) executeAsset(db, "voxtype_upgrade_3.sql")
  }

  private fun asset(name: String) = readSql(name)
  private fun executeAsset(db: SQLiteDatabase, name: String) {
    asset(name).split(';').map { it.trim() }.filter { it.isNotBlank() }.forEach { db.execSQL(it) }
  }

  private fun setting(key: String, fallback: String): String = readableDatabase.rawQuery(
    "SELECT value FROM settings WHERE key = ?", arrayOf(key)
  ).use { if (it.moveToFirst()) it.getString(0) else fallback }

  private fun putSetting(key: String, value: String) {
    writableDatabase.insertWithOnConflict("settings", null, ContentValues().apply {
      put("key", key); put("value", value)
    }, SQLiteDatabase.CONFLICT_REPLACE)
  }

  var bubbleEnabled: Boolean
    get() = setting(KEY_BUBBLE, "1") == "1"
    set(value) = putSetting(KEY_BUBBLE, if (value) "1" else "0")
  var cleanupEnabled: Boolean
    get() = setting(KEY_CLEANUP, "0") == "1"
    set(value) = putSetting(KEY_CLEANUP, if (value) "1" else "0")
  val vocabulary: List<String> get() = DictionarySync.cached(context)
  internal var legacyVocabulary: List<String>
    get() {
      val entries = JSONArray(setting("vocabulary", "[]"))
      return List(entries.length()) { entries.getString(it) }
    }
    set(value) {
      val terms = value.map { it.trim() }.filter { it.isNotEmpty() }.distinct()
      require(terms.size <= 100 && terms.all { it.length <= 100 }) {
        "Use at most 100 dictionary terms, each 1–100 characters."
      }
      putSetting("vocabulary", JSONArray(terms).toString())
    }
  fun save(userId: String, text: String, original: String, duration: Long, audio: File?, apiUrl: String?, id: String = UUID.randomUUID().toString(), createdAt: Long = System.currentTimeMillis()): String {
    val now = createdAt
    val words = if (text.isBlank()) 0 else text.trim().split(Regex("\\s+")).count { it.isNotBlank() }
    val db = writableDatabase
    db.beginTransaction()
    try { db.insertOrThrow("dictations", null, ContentValues().apply {
      put("id", id); put("user_id", userId); put("text", text)
      put("created_at", now); put("updated_at", now); put("duration_ms", duration)
      put("word_count", words)
      put("delivery", "saved"); put("audio_file", audio?.absolutePath)
      put("upload_api_url", apiUrl)
    })
    saveRecovery(id, userId, original, now, duration, audio)
    db.setTransactionSuccessful()
    } finally { db.endTransaction() }
    pruneAudio()
    onChanged()
    return id
  }

  /** Cloud IDs are idempotent. Never replace pending local edits or local audio paths. */
  fun restore(userId: String, apiUrl: String, rows: JSONArray) {
    val db = writableDatabase
    var changed = false
    db.beginTransaction()
    try {
      for (i in 0 until rows.length()) {
        val row = rows.getJSONObject(i)
        val id = row.getString("id")
        require(id.isNotBlank() && id.length <= 200)
        val text = row.getString("text")
        val inserted = db.insertWithOnConflict("dictations", null, ContentValues().apply {
          put("id", id); put("user_id", userId); put("text", text)
          put("created_at", row.getLong("createdAt")); put("updated_at", row.getLong("updatedAt"))
          put("duration_ms", row.getLong("durationMs")); put("word_count", row.getInt("words"))
          put("delivery", "saved"); put("upload_api_url", apiUrl); put("uploaded", 1)
        }, SQLiteDatabase.CONFLICT_IGNORE)
        changed = changed || inserted != -1L
      }
      db.setTransactionSuccessful()
    } finally { db.endTransaction() }
    if (changed) { onChanged(); VoxTypeNativeModule.changed("analytics") }
  }

  private fun historySyncKey(userId: String, apiUrl: String) =
    "historySync:${JSONArray().put(apiUrl).put(userId)}"

  fun historySyncCursor(userId: String, apiUrl: String): Long? = readableDatabase.rawQuery(
    "SELECT value FROM settings WHERE key = ?", arrayOf(historySyncKey(userId, apiUrl))
  ).use { if (it.moveToFirst()) it.getString(0).toLong() else null }

  /** Apply a complete page and its cursor together. Pending local text and audio stay local. */
  fun applyHistoryChanges(userId: String, apiUrl: String, changes: JSONArray,
    baselineIds: Set<String>?, cursor: Long?) {
    val db = writableDatabase
    var changed = false
    db.beginTransaction()
    try {
      for (i in 0 until changes.length()) {
        val change = changes.getJSONObject(i)
        val id = change.getString("id")
        require(id.isNotBlank() && id.length <= 200 && change.has("data"))
        if (change.isNull("data")) {
          changed = db.delete("dictations", "id = ? AND user_id = ? AND upload_api_url = ? AND uploaded = 1",
            arrayOf(id, userId, apiUrl)) > 0 || changed
        } else {
          val row = change.getJSONObject("data")
          require(row.getString("id") == id)
          val text = row.getString("text")
          val createdAt = row.getLong("createdAt")
          val updatedAt = row.getLong("updatedAt")
          val duration = row.getLong("durationMs")
          val words = row.getInt("words")
          val values = ContentValues().apply {
            put("text", text); put("created_at", createdAt); put("updated_at", updatedAt)
            put("duration_ms", duration); put("word_count", words)
          }
          val updated = db.update("dictations", values,
            "id = ? AND user_id = ? AND upload_api_url = ? AND uploaded = 1 AND " +
              "(text != ? OR created_at != ? OR duration_ms != ? OR word_count != ?)",
            arrayOf(id, userId, apiUrl, text, createdAt.toString(), duration.toString(), words.toString()))
          if (updated > 0) changed = true
          val inserted = db.insertWithOnConflict("dictations", null, ContentValues(values).apply {
            put("id", id); put("user_id", userId); put("delivery", "saved")
            put("upload_api_url", apiUrl); put("uploaded", 1)
          }, SQLiteDatabase.CONFLICT_IGNORE)
          if (inserted != -1L) changed = true
        }
      }
      if (baselineIds != null) {
        val removed = mutableListOf<String>()
        db.rawQuery("SELECT id FROM dictations WHERE user_id = ? AND upload_api_url = ? AND uploaded = 1",
          arrayOf(userId, apiUrl)).use { rows ->
          while (rows.moveToNext()) if (rows.getString(0) !in baselineIds) removed += rows.getString(0)
        }
        for (id in removed) {
          changed = db.delete("dictations", "id = ? AND user_id = ? AND upload_api_url = ? AND uploaded = 1",
            arrayOf(id, userId, apiUrl)) > 0 || changed
        }
      }
      if (cursor != null) db.insertWithOnConflict("settings", null, ContentValues().apply {
        put("key", historySyncKey(userId, apiUrl)); put("value", cursor.toString())
      }, SQLiteDatabase.CONFLICT_REPLACE)
      db.setTransactionSuccessful()
    } finally { db.endTransaction() }
    if (changed) { onChanged(); VoxTypeNativeModule.changed("analytics") }
  }

  /** A complete successful cloud listing reconciles deletions; pending uploads are never removed. */
  fun reconcile(userId: String, apiUrl: String, cloudIds: Set<String>) {
    val db = writableDatabase
    db.beginTransaction()
    try {
      val removed = mutableListOf<Pair<String, String?>>()
      db.rawQuery("SELECT id,audio_file FROM dictations WHERE user_id = ? AND upload_api_url = ? AND uploaded = 1", arrayOf(userId, apiUrl)).use { cursor ->
        while (cursor.moveToNext()) if (cursor.getString(0) !in cloudIds) removed += cursor.getString(0) to cursor.getString(1)
      }
      if (removed.isNotEmpty()) { onChanged(); VoxTypeNativeModule.changed("analytics") }
      removed.forEach { (id, _) -> db.delete("dictations", "id = ? AND user_id = ? AND uploaded = 1", arrayOf(id, userId)) }
      db.setTransactionSuccessful()
      // Recordings are pruned separately; never follow paths received from the cloud.
    } finally { db.endTransaction() }
  }

  fun page(userId: String, cursor: String?, query: String = ""): Map<String, Any?> {
    val parts = cursor?.split(":", limit = 2)
    val time = parts?.firstOrNull()?.toLongOrNull() ?: Long.MAX_VALUE
    val id = parts?.getOrNull(1) ?: ""
    val items = dictations(userId, time, id, query)
    val more = items.size > 12
    val page = items.take(12)
    val last = page.lastOrNull()
    return mapOf("items" to page, "nextCursor" to if (more && last != null) "${last["createdAt"]}:${last["id"]}" else null)
  }
  fun dictations(userId: String, before: Long = Long.MAX_VALUE, beforeId: String = "", query: String = ""): List<Map<String, Any?>> {
    val result = mutableListOf<Map<String, Any?>>()
    readableDatabase.rawQuery("SELECT id,user_id,text,original_text,created_at,updated_at,duration_ms,word_count,delivery,audio_file FROM dictations WHERE user_id = ? AND instr(lower(text),lower(?)) > 0 AND (created_at < ? OR (created_at = ? AND id < ?)) ORDER BY created_at DESC, id DESC LIMIT 13", arrayOf(userId, query.trim(), before.toString(), before.toString(), beforeId)).use { cursor ->
      while (cursor.moveToNext()) result += mapOf(
        "id" to cursor.getString(0), "userId" to cursor.getString(1), "text" to cursor.getString(2),
        "originalText" to cursor.getString(3), "createdAt" to cursor.getLong(4), "updatedAt" to cursor.getLong(5),
        "durationMs" to cursor.getLong(6), "wordCount" to cursor.getInt(7), "delivery" to cursor.getString(8),
        "audioFile" to cursor.getString(9)
      )
    }
    return result
  }

  /** Called only after cloud deletion succeeds, under the synchronization lock. */
  fun delete(userId: String, id: String, apiUrl: String) {
    writableDatabase.delete("dictations", "id = ? AND user_id = ? AND (upload_api_url = ? OR upload_api_url IS NULL)", arrayOf(id,userId,apiUrl))
    onChanged()
  }

  fun text(id: String): String? = readableDatabase.rawQuery("SELECT text FROM dictations WHERE id = ?", arrayOf(id)).use {
    if (it.moveToFirst()) it.getString(0) else null
  }

  fun setDelivery(id: String, delivery: String) {
    require(delivery in VALID_DELIVERIES) { "delivery must be one of $VALID_DELIVERIES" }
    writableDatabase.execSQL("UPDATE dictations SET delivery = ?, updated_at = ? WHERE id = ?",
      arrayOf<Any>(delivery, System.currentTimeMillis(), id))
    onChanged()
  }

  fun copyToClipboard(id: String): Boolean {
    val value = text(id) ?: return false
    return try {
      val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
      clipboard.setPrimaryClip(ClipData.newPlainText("VoxType transcript", value))
      setDelivery(id, "copied")
      true
    } catch (e: Exception) {
      LocalDiagnostics.record(context, LocalDiagnostics.Event.clipboard_failed)
      VoxLog.e("copyToClipboard failed for $id", e)
      false
    }
  }

  fun saveRecovery(id: String, userId: String, original: String, createdAt: Long, duration: Long, audio: File?) {
    val db = writableDatabase
    db.beginTransaction()
    try {
      db.insertWithOnConflict("local_recordings", null, ContentValues().apply {
        put("id", id); put("user_id", userId); put("original_text", original)
        put("created_at", createdAt); put("duration_ms", duration); put("audio_file", audio?.absolutePath)
      }, SQLiteDatabase.CONFLICT_REPLACE)
      db.execSQL("DELETE FROM local_recordings WHERE id NOT IN (SELECT id FROM local_recordings ORDER BY created_at DESC,id DESC LIMIT 10)")
      db.setTransactionSuccessful()
    } finally { db.endTransaction() }
  }

  fun discardRecovery(userId: String, id: String) {
    writableDatabase.delete("local_recordings", "user_id = ? AND id = ?", arrayOf(userId, id))
    onChanged()
  }

  /** One transaction replaces the existing ID, raw original and upload revision. Failed retries never call this. */
  fun replaceTranscript(userId: String, id: String, raw: String, text: String, apiUrl: String) {
    require(raw.isNotBlank() && text.isNotBlank() && raw.length <= 100_000 && text.length <= 100_000) { "No usable transcript received. The previous text is unchanged." }
    val db = writableDatabase
    db.beginTransaction()
    try {
      val take = db.rawQuery("SELECT created_at,duration_ms,audio_file FROM local_recordings WHERE user_id = ? AND id = ?", arrayOf(userId,id)).use {
        check(it.moveToFirst()) { "Recording no longer available" }
        Triple(it.getLong(0), it.getLong(1), it.getString(2))
      }
      db.rawQuery("SELECT user_id FROM dictations WHERE id = ?", arrayOf(id)).use {
        check(!it.moveToFirst() || it.getString(0) == userId) { "Account changed" }
      }
      db.delete("dictations", "id = ? AND user_id = ?", arrayOf(id,userId))
      db.insertOrThrow("dictations", null, ContentValues().apply {
        put("id", id); put("user_id", userId); put("text", text)
        put("created_at", take.first); put("updated_at", System.currentTimeMillis()); put("duration_ms", take.second)
        put("word_count", text.trim().split(Regex("\\s+")).size); put("delivery", "saved")
        put("audio_file", take.third); put("upload_api_url", apiUrl); put("uploaded", 0)
      })
      db.execSQL("UPDATE local_recordings SET original_text = ? WHERE id = ? AND user_id = ?", arrayOf(raw,id,userId))
      db.setTransactionSuccessful()
    } finally { db.endTransaction() }
    onChanged()
  }

  fun localRecordings(userId: String): List<Map<String, Any?>> {
    val rows = mutableListOf<Map<String, Any?>>()
    readableDatabase.rawQuery("SELECT id,original_text,created_at,duration_ms,audio_file FROM local_recordings WHERE user_id = ? ORDER BY created_at DESC,id DESC LIMIT 10", arrayOf(userId)).use { cursor ->
      while (cursor.moveToNext()) rows += mapOf("id" to cursor.getString(0), "originalText" to cursor.getString(1),
        "createdAt" to cursor.getLong(2), "durationMs" to cursor.getLong(3),
        "audioAvailable" to (cursor.getString(4)?.let { File(it).isFile } == true))
    }
    return rows
  }

  fun recoveryAudio(userId: String, id: String): File? = readableDatabase.rawQuery(
    "SELECT audio_file FROM local_recordings WHERE id = ? AND user_id = ?", arrayOf(id, userId)
  ).use { cursor ->
    if (!cursor.moveToFirst()) return@use null
    val file = cursor.getString(0)?.let { File(it) } ?: return@use null
    if (file.canonicalFile.parentFile == File(context.filesDir, "recordings").canonicalFile && file.isFile) file else null
  }

  fun pruneAudio() {
    try {
      val query = asset("audio_to_prune.sql")
      val expired = mutableListOf<Pair<String, String>>()
      readableDatabase.rawQuery(query, arrayOf(AUDIO_LIMIT.toString())).use { cursor ->
        while (cursor.moveToNext()) expired += cursor.getString(0) to cursor.getString(1)
      }
      for ((id, path) in expired) {
        val file = File(path)
        val directory = File(context.filesDir, "recordings").canonicalFile
        if (file.canonicalFile.parentFile != directory) continue
        if (!file.exists() || file.delete()) {
          writableDatabase.execSQL("UPDATE dictations SET audio_file = NULL WHERE id = ?", arrayOf(id))
          writableDatabase.execSQL("UPDATE local_recordings SET audio_file = NULL WHERE audio_file = ?", arrayOf(path))
        } else VoxLog.w("could not delete old recording")
      }
      // Include completed files left without a row after a crash or failed save.
      // An active microphone writes .part, so it never enters this list.
      val completed = File(context.filesDir, "recordings").listFiles()
        ?.filter { it.isFile && it.extension == "wav" }
        ?.sortedWith(compareByDescending<File> { it.lastModified() }.thenByDescending { it.name })
        ?: emptyList()
      for (file in completed.drop(AUDIO_LIMIT)) {
        if (file.delete()) {
          writableDatabase.execSQL("UPDATE dictations SET audio_file = NULL WHERE audio_file = ?", arrayOf(file.absolutePath))
          writableDatabase.execSQL("UPDATE local_recordings SET audio_file = NULL WHERE audio_file = ?", arrayOf(file.absolutePath))
        } else VoxLog.w("could not delete old recording")
      }
    } catch (e: Exception) {
      VoxLog.e("pruneAudio failed", e)
    }
  }

  /** Upgrade old local rows only for their existing account and the current API. */
  fun prepareUploads(userId: String, apiUrl: String) {
    writableDatabase.execSQL("UPDATE dictations SET upload_api_url = ? WHERE user_id = ? AND upload_api_url IS NULL",
      arrayOf(apiUrl, userId))
  }

  fun pendingUploads(userId: String, apiUrl: String): List<PendingDictation> {
    val result = mutableListOf<PendingDictation>()
    readableDatabase.rawQuery(asset("pending_uploads.sql"), arrayOf(userId, apiUrl)).use { cursor ->
      while (cursor.moveToNext()) {
        val text = cursor.getString(2)
        if (text.isBlank()) continue
        val payload = JSONObject().put("text", text)
          .put("createdAt", cursor.getLong(4)).put("durationMs", cursor.getLong(5))
          .put("source", "mobile")
        result += PendingDictation(cursor.getString(0), payload)
      }
    }
    return result
  }

  fun acknowledgeUpload(item: PendingDictation) {
    writableDatabase.execSQL(asset("acknowledge_upload.sql"), arrayOf(item.id))
  }
}

data class PendingDictation(val id: String, val payload: JSONObject)
