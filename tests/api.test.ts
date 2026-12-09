import { createDictionaryService } from '../apps/api/src/modules/dictionary/dictionary.service';
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { readFile, readdir } from 'node:fs/promises';
import { Miniflare, convertV4MiniflareOptions } from 'miniflare';
import { createAnalyticsService } from '../apps/api/src/modules/analytics/analytics.service';
import {
  cleanupCost,
  parseUsage,
  speechCost,
} from '../apps/api/src/modules/analytics/analytics.costs';
import { wordsPerMinute, startOfRange } from '../apps/api/src/modules/analytics/analytics.utils';
import { createDictationService } from '../apps/api/src/modules/dictations/dictation.service';
import { cleanTranscript } from '../apps/api/src/modules/speech/speech.service';
import { createAuthService, localEmailSignIn } from '../apps/api/src/modules/auth/auth.service';
import apiApp from '../apps/api/src/index';
import { createHmac } from 'node:crypto';

const worker = new Miniflare(
  convertV4MiniflareOptions({
    modules: true,
    script: 'export default {fetch(){return new Response("ok")}}',
    compatibilityDate: '2026-10-02',
    d1Databases: ['DB'],
  }),
);
const db = await worker.getD1Database('DB');
const transcripts = createDictationService(db);
const analytics = createAnalyticsService(db);
before(async () => {
  const directory = new URL('../apps/api/migrations/', import.meta.url);
  for (const name of (await readdir(directory)).filter((name) => name.endsWith('.sql')).sort()) {
    if (name.startsWith('0005_')) {
      // Simulate a production database containing history before the feed exists.
      await db
        .prepare(
          "INSERT INTO user (id,name,email,email_verified,created_at,updated_at) VALUES ('before-migration','Before','before@example.test',0,0,0)",
        )
        .run();
      await db
        .prepare(
          "INSERT INTO dictation (id,user_id,text,created_at,updated_at,duration_ms,word_count,source) VALUES ('old-record','before-migration','old record',1,1,1000,2,'desktop')",
        )
        .run();
    }
    const sql = await readFile(new URL(name, directory), 'utf8');
    for (const statement of sql
      .split('--> statement-breakpoint')
      .map((part) => part.trim())
      .filter(Boolean))
      await db.prepare(statement).run();
  }
  for (const id of ['alice', 'bob', 'empty'])
    await db
      .prepare(
        'INSERT INTO user (id,name,email,email_verified,created_at,updated_at) VALUES (?,?,?,0,?,?)',
      )
      .bind(id, id, `${id}@example.test`, Date.now(), Date.now())
      .run();
});
after(() => worker.dispose());
test('incremental history backfills, pages changes, handles deletions, and isolates users', async () => {
  const backfilled = await transcripts.changes('before-migration', 0, 100);
  assert.equal(backfilled.changes.length, 1);
  assert.equal(backfilled.changes[0]?.data?.text, 'old record');
  assert.equal(
    (await transcripts.changes('before-migration', backfilled.cursor, 100)).changes.length,
    0,
  );
  for (const user of ['sync-owner', 'sync-other']) {
    await db
      .prepare(
        'INSERT INTO user (id,name,email,email_verified,created_at,updated_at) VALUES (?,?,?,0,0,0)',
      )
      .bind(user, user, `${user}@example.test`)
      .run();
  }
  const input = { text: 'original', createdAt: 5, durationMs: 1000, source: 'mobile' as const };
  await transcripts.upsert('sync-owner', 'sync-one', input);
  await transcripts.upsert('sync-owner', 'sync-two', input);
  await transcripts.upsert('sync-other', 'sync-private', input);
  const first = await transcripts.changes('sync-owner', 0, 1);
  assert.equal(first.hasMore, true);
  assert.equal(first.changes[0]?.id, 'sync-one');
  const second = await transcripts.changes('sync-owner', first.cursor, 1);
  assert.equal(second.hasMore, false);
  assert.equal(second.changes[0]?.id, 'sync-two');
  await transcripts.upsert('sync-owner', 'sync-one', { ...input, text: 'edited' });
  await transcripts.remove('sync-owner', 'sync-two');
  const updates = await transcripts.changes('sync-owner', second.cursor, 100);
  assert.deepEqual(
    updates.changes.map((change) => [change.id, change.data?.text ?? null]),
    [
      ['sync-one', 'edited'],
      ['sync-two', null],
    ],
  );
  const caughtUp = await transcripts.changes('sync-owner', updates.cursor, 100);
  assert.deepEqual(caughtUp, { changes: [], cursor: updates.cursor, hasMore: false });
  const plan = await db
    .prepare(
      `EXPLAIN QUERY PLAN SELECT c.sequence, d.text FROM dictation_change c
       LEFT JOIN dictation d ON d.id = c.dictation_id AND d.user_id = c.user_id
       WHERE c.user_id = ? AND c.sequence > ? ORDER BY c.sequence LIMIT ?`,
    )
    .bind('sync-owner', updates.cursor, 101)
    .all<{ detail: string }>();
  assert.ok(
    plan.results.some((row: { detail: string }) =>
      row.detail.includes('dictation_change_user_sequence_idx'),
    ),
  );
  // Retried, unchanged PUTs must not create unnecessary feed entries.
  await transcripts.upsert('sync-owner', 'sync-one', { ...input, text: 'edited' });
  assert.equal((await transcripts.changes('sync-owner', updates.cursor, 100)).changes.length, 0);
  await transcripts.remove('sync-owner', 'sync-one');
  await transcripts.upsert('sync-owner', 'sync-one', { ...input, text: 'recreated' });
  const replay = await transcripts.changes('sync-owner', updates.cursor, 100);
  assert.ok(replay.changes.every((change) => change.data?.text === 'recreated'));
  const { dictationChangesSchema } =
    await import('../apps/api/src/modules/dictations/dictation.validation');
  assert.equal(dictationChangesSchema.safeParse({ after: '-1' }).success, false);
  assert.equal(dictationChangesSchema.safeParse({ after: '9007199254740992' }).success, false);
  assert.equal(dictationChangesSchema.safeParse({}).data?.after, 0);

  // A change during a multi-page sync must still appear after the previous cursor.
  await transcripts.upsert('sync-owner', 'sync-three', input);
  const partial = await transcripts.changes('sync-owner', updates.cursor, 1);
  await transcripts.remove('sync-owner', 'sync-three');
  const remaining = await transcripts.changes('sync-owner', partial.cursor, 100);
  assert.ok(remaining.changes.some((change) => change.id === 'sync-three' && change.data === null));
  await db.prepare("DELETE FROM user WHERE id = 'sync-owner'").run();
  assert.equal((await transcripts.changes('sync-owner', 0, 100)).changes.length, 0);
});
test('sessions last 90 days, renew with activity, and still honor expiry and sign-out', async () => {
  const secret = 'voxtype-session-test-secret-with-at-least-32-characters';
  const auth = createAuthService({
    DB: db,
    API_URL: 'http://localhost:8787',
    AUTH_URL: 'http://localhost:8787',
    CLIENT_ORIGINS: 'tauri://localhost',
    BETTER_AUTH_SECRET: secret,
    GOOGLE_CLIENT_ID: 'test-client',
    GOOGLE_CLIENT_SECRET: 'test-secret',
    ALLOWED_EMAIL: 'prajwalreddy.dev@gmail.com',
    DEEPGRAM_API_KEY: 'unused-test-key',
    OPENCODE_API_KEY: 'unused-test-key',
  });
  const context = await auth.$context;
  const created = await context.internalAdapter.createSession('alice');
  assert.ok(created);
  const lifetime = 90 * 24 * 60 * 60 * 1000;
  assert.ok(Math.abs(created.expiresAt.getTime() - Date.now() - lifetime) < 5000);
  const signature = createHmac('sha256', secret).update(created.token).digest('base64');
  const headers = new Headers({ authorization: `Bearer ${created.token}.${signature}` });

  // An old but unexpired persisted bearer renews without requiring another OAuth flow.
  await db
    .prepare('UPDATE session SET expires_at = ? WHERE id = ?')
    .bind(Date.now() + 2 * 24 * 60 * 60 * 1000, created.id)
    .run();
  const renewed = await auth.api.getSession({ headers });
  assert.equal(renewed?.session.token, created.token);
  assert.ok(Math.abs(renewed!.session.expiresAt.getTime() - Date.now() - lifetime) < 5000);
  const sameDay = await auth.api.getSession({ headers });
  assert.equal(sameDay?.session.expiresAt.getTime(), renewed!.session.expiresAt.getTime());

  await auth.api.signOut({ headers });
  assert.equal(await auth.api.getSession({ headers }), null);

  const expired = await context.internalAdapter.createSession('alice');
  assert.ok(expired);
  await db
    .prepare('UPDATE session SET expires_at = ? WHERE id = ?')
    .bind(Date.now() - 1000, expired.id)
    .run();
  const expiredSignature = createHmac('sha256', secret).update(expired.token).digest('base64');
  assert.equal(
    await auth.api.getSession({
      headers: new Headers({ authorization: `Bearer ${expired.token}.${expiredSignature}` }),
    }),
    null,
  );
});
test('local email sign-in creates reusable accounts and real revocable sessions; production rejects it', async () => {
  const env: Env = {
    DB: db,
    API_URL: 'http://localhost:8787',
    AUTH_URL: 'http://localhost:8787',
    CLIENT_ORIGINS: 'tauri://localhost',
    BETTER_AUTH_SECRET: 'local-email-test-secret-with-at-least-32-characters',
    GOOGLE_CLIENT_ID: '',
    GOOGLE_CLIENT_SECRET: '',
    ALLOWED_EMAIL: 'prajwalreddy.dev@gmail.com',
    DEEPGRAM_API_KEY: 'unused',
    OPENCODE_API_KEY: 'unused',
  };
  const execution = { waitUntil() {}, passThroughOnException() {}, props: {} };
  const endpoint = 'http://localhost:8787/api/local-auth/sign-in';
  const response = await apiApp.request(
    endpoint,
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ email: '  Local@Example.test  ' }),
    },
    env,
    execution,
  );
  assert.equal(response.status, 200);
  assert.equal(response.headers.get('cache-control'), 'no-store');
  const token = response.headers.get('set-auth-token');
  assert.ok(token);
  const body = (await response.json()) as { user: { id: string; email: string } };
  assert.equal(body.user.email, 'local@example.test');
  const auth = createAuthService(env);
  const headers = new Headers({ authorization: `Bearer ${token}` });
  assert.equal((await auth.api.getSession({ headers }))?.user.id, body.user.id);
  const me = await apiApp.request('http://localhost:8787/v1/me', { headers }, env, execution);
  assert.equal(me.status, 200); // Local accounts do not need the production email allowlist.
  const repeated = await Promise.all(
    [1, 2].map(() => localEmailSignIn(env, endpoint, { email: 'LOCAL@example.test' })),
  );
  assert.ok(repeated.every((result) => result.user.id === body.user.id));
  assert.notEqual(repeated[0]?.token, token);
  await auth.api.signOut({ headers });
  assert.equal(await auth.api.getSession({ headers }), null);
  assert.equal(
    (await apiApp.request('http://localhost:8787/v1/me', { headers }, env, execution)).status,
    401,
  );

  for (const email of ['', 'invalid', 'x'.repeat(255) + '@test.com']) {
    await assert.rejects(localEmailSignIn(env, endpoint, { email }), { status: 400 });
  }
  const production: Env = {
    ...env,
    API_URL: 'https://voxtype-api-production.prajwalreddy-dev.workers.dev',
    AUTH_URL: 'https://voxtype-api-production.prajwalreddy-dev.workers.dev',
    GOOGLE_CLIENT_ID: 'google-client',
    GOOGLE_CLIENT_SECRET: 'google-secret',
  };
  assert.ok(createAuthService(production).options.socialProviders?.google);
  const localAccountOnProduction = await apiApp.request(
    `${production.API_URL}/v1/me`,
    { headers: { authorization: `Bearer ${repeated[0]!.token}` } },
    production,
    execution,
  );
  assert.equal(localAccountOnProduction.status, 403);
  for (const [target, url] of [
    [production, endpoint],
    [production, `${production.API_URL}/api/local-auth/sign-in`],
    [env, 'https://dev-tunnel.example.test/api/local-auth/sign-in'],
  ] as const) {
    const blocked = await apiApp.request(
      url,
      {
        method: 'POST',
        headers: { 'content-type': 'application/json', 'x-forwarded-host': 'localhost' },
        body: JSON.stringify({ email: 'attacker@example.test', development: true }),
      },
      target,
      execution,
    );
    assert.equal(blocked.status, 404);
  }
  assert.equal(
    await db
      .prepare("SELECT COUNT(*) AS n FROM user WHERE email='attacker@example.test'")
      .first('n'),
    0,
  );
});

test('costs use duration and provider token usage, never word count', () => {
  assert.deepEqual(speechCost(60000), { min: 0.0048, max: 0.0071 });
  assert.deepEqual(speechCost(-1), { min: 0, max: 0 });
  assert.equal(
    cleanupCost({
      prompt_tokens: 1_000_000,
      cached_tokens: 500_000,
      completion_tokens: 100_000,
    }),
    0.273,
  );
  assert.equal(
    cleanupCost({
      prompt_tokens: 1_000_000,
      cached_tokens: 500_000,
      completion_tokens: 100_000,
      cost_usd: 0.0123,
    }),
    0.0123,
  );
  assert.deepEqual(
    parseUsage({
      prompt_tokens: 100,
      completion_tokens: 2,
      prompt_tokens_details: { cached_tokens: 20 },
      cost: 0,
      opencode: { list_cost: 0.00042, allowance: 0.0004 },
    }),
    {
      prompt_tokens: 100,
      completion_tokens: 2,
      cached_tokens: 20,
      cost_usd: 0.00042,
    },
  );
  for (const invalid of [
    null,
    {},
    { prompt_tokens: -1, completion_tokens: 2 },
    { prompt_tokens: 1, completion_tokens: 2, prompt_cache_hit_tokens: 3 },
  ])
    assert.equal(parseUsage(invalid), null);
  assert.equal(wordsPerMinute(12, 0), 0);
  assert.equal(wordsPerMinute(100, 60000), 100);
  assert.equal(startOfRange('all'), null);
  assert.equal(startOfRange('7d', 604800000)?.getTime(), 86400000);
});
test('cursor pagination is stable for equal timestamps and excludes other accounts', async () => {
  const now = Date.now();
  for (let index = 0; index < 25; index++)
    await transcripts.upsert('alice', `page-${String(index).padStart(2, '0')}`, {
      text: 'two words',
      createdAt: now,
      durationMs: 60000,
      source: index % 2 ? 'mobile' : 'desktop',
    });
  await transcripts.upsert('bob', 'private', {
    text: 'private transcript',
    createdAt: now + 1,
    durationMs: 1000,
    source: 'mobile',
  });
  const first = await transcripts.list('alice', { limit: 12 });
  assert.equal(first.data.length, 12);
  assert.ok(first.nextCursor);
  const second = await transcripts.list('alice', { limit: 12, cursor: first.nextCursor });
  const third = await transcripts.list('alice', { limit: 12, cursor: second.nextCursor! });
  assert.equal(third.data.length, 1);
  assert.equal(third.nextCursor, null);
  assert.equal(
    new Set([...first.data, ...second.data, ...third.data].map((row) => row.id)).size,
    25,
  );
  assert.equal((await transcripts.list('alice', { limit: 12, q: 'private' })).data.length, 0);
  await assert.rejects(transcripts.get('bob', 'page-00'));
  await assert.rejects(
    transcripts.upsert('bob', 'page-00', {
      text: 'replace',
      createdAt: now,
      durationMs: 1,
      source: 'mobile',
    }),
  );
  await assert.rejects(transcripts.list('alice', { limit: 12, cursor: 'invalid' }));
});
test('analytics deduplicate retried uploads, aggregate both clients and isolate usage', async () => {
  await transcripts.upsert('alice', 'page-00', {
    text: 'two words',
    createdAt: Date.now(),
    durationMs: 60000,
    source: 'desktop',
  });
  await db
    .prepare('INSERT INTO speech_usage VALUES (?,?,?,?,?,?,?)')
    .bind('cleanup-1', 'alice', Date.now(), 100, 0, 50, 0.00009)
    .run();
  await db
    .prepare('INSERT INTO speech_usage VALUES (?,?,?,?,?,?,?)')
    .bind('cleanup-2', 'bob', Date.now(), 100, 0, 50, 9)
    .run();
  const data = await analytics.get('alice', '30d');
  assert.equal(data.summary.dictations, 25);
  assert.equal(data.summary.totalWords, 50);
  assert.equal(data.summary.totalDurationMs, 1500000);
  assert.equal(data.summary.averageDurationMs, 60000);
  assert.equal(data.costs.deepseek, 0.00009);
  assert.equal(data.costs.cleanupRequests, 1);
  assert.equal(
    data.daily.reduce((total, row) => total + row.words, 0),
    50,
  );
  const empty = await analytics.get('empty', 'all');
  assert.equal(empty.summary.averageDurationMs, 0);
  assert.equal(empty.costs.deepseek, 0);
  assert.deepEqual(empty.daily, []);
  await transcripts.remove('alice', 'page-00');
  assert.equal((await analytics.get('alice', 'all')).costs.cleanupRequests, 1);
});
test('cleanup uses OpenCode Go DeepSeek V4.1 Flash 1017 with reasoning off', async () => {
  const requests: { url: string; init?: RequestInit }[] = [];
  const mock = (body: unknown, status = 200) =>
    (async (url: RequestInfo | URL, init?: RequestInit) => {
      requests.push({ url: String(url), init });
      return Response.json(body, { status });
    }) as typeof fetch;
  const result = await cleanTranscript(
    'hello',
    'test',
    'test-session',
    mock({
      choices: [{ message: { content: 'Hello.' } }],
      usage: {
        prompt_tokens: 100,
        completion_tokens: 2,
        prompt_tokens_details: { cached_tokens: 20 },
        cost: 0,
        opencode: { list_cost: 0.00042, allowance: 0.0004 },
      },
    }),
  );
  assert.equal(result.text, 'Hello.');
  assert.equal(result.usage?.prompt_tokens, 100);
  assert.equal(result.usage?.cached_tokens, 20);
  assert.equal(result.usage?.cost_usd, 0.00042);
  assert.equal(requests[0]?.url, 'https://opencode.ai/inference/go/openai/v1/chat/completions');
  assert.equal(new Headers(requests[0]?.init?.headers).get('authorization'), 'Bearer test');
  assert.equal(new Headers(requests[0]?.init?.headers).get('x-opencode-session'), 'test-session');
  const requestBody = JSON.parse(String(requests[0]?.init?.body));
  assert.equal(requestBody.model, 'deepseek-v4.1-flash');
  assert.equal(requestBody.reasoning_effort, 'none');
  assert.equal(requestBody.stream, false);
  assert.equal(
    (await cleanTranscript('hello', 'test', 'test-session', mock({}, 503))).text,
    'hello',
  );
  const missing = await cleanTranscript(
    'hello',
    'test',
    'test-session',
    mock({ choices: [{ message: { content: 'Hello.' } }] }),
  );
  assert.equal(missing.usage, null);
  assert.equal(missing.metered, true);
  assert.equal((await cleanTranscript('hello', '', 'test-session', mock({}))).text, 'hello');
});

test('local calendar ranges handle fractional offsets, midnight and DST without losing records', async () => {
  const userId = 'calendar';
  await db
    .prepare(
      'INSERT INTO user (id,name,email,email_verified,created_at,updated_at) VALUES (?,?,?,0,0,0)',
    )
    .bind(userId, userId, 'calendar@example.test')
    .run();
  const add = async (id: string, time: string, words = 2) =>
    transcripts.upsert(userId, id, {
      text: Array<string>(words).fill('word').join(' '),
      createdAt: Date.parse(time),
      durationMs: 60000,
      source: 'mobile',
    });
  await add('before-india-midnight', '2026-10-10T18:29:59Z');
  await add('after-india-midnight', '2026-10-10T18:30:00Z');
  const india = await analytics.get(userId, '7d', 'Asia/Kolkata', Date.parse('2026-10-11T12:00Z'));
  assert.equal(india.period.start, '2026-10-05');
  assert.equal(india.daily.find((d) => d.date === '2026-10-10')?.dictations, 1);
  assert.equal(india.daily.find((d) => d.date === '2026-10-11')?.dictations, 1);
  assert.deepEqual(india.streaks, { current: 2, longest: 2 });
  assert.equal(india.activity.days.length, 98);
  assert.equal(new Date(`${india.activity.start}T12:00Z`).getUTCDay(), 1);
  await add('outside-seven', '2026-10-27T03:59:59Z');
  await add('start-seven', '2026-10-27T04:00:00Z');
  await add('dst-first-130', '2026-11-01T05:30:00Z');
  await add('dst-second-130', '2026-11-01T06:30:00Z');
  await add('future', '2026-11-03T10:00Z');
  const ny = await analytics.get(userId, '7d', 'America/New_York', Date.parse('2026-11-02T16:00Z'));
  assert.equal(ny.period.start, '2026-10-27');
  assert.equal(ny.summary.dictations, 3);
  assert.equal(ny.daily.find((d) => d.date === '2026-11-01')?.dictations, 2);
  assert.equal(ny.daily.find((d) => d.date === '2026-11-02')?.dictations, 0);
  const { startOfRange: rangeStart } =
    await import('../apps/api/src/modules/analytics/analytics.utils');
  assert.equal(
    rangeStart('7d', Date.parse('2026-11-02T16:00Z'), 'America/New_York')?.toISOString(),
    '2026-10-27T04:00:00.000Z',
  );
});

test('full-history streaks remain independent of range and the bounded calendar; CSV contains real daily data', async () => {
  const owner = 'streaks';
  await db
    .prepare(
      'INSERT INTO user (id,name,email,email_verified,created_at,updated_at) VALUES (?,?,?,0,0,0)',
    )
    .bind(owner, owner, 'streaks@example.test')
    .run();
  for (let day = 1; day <= 10; day++)
    await transcripts.upsert(owner, `old-${day}`, {
      text: 'one two three',
      createdAt: Date.parse(`2025-01-${String(day).padStart(2, '0')}T12:00Z`),
      durationMs: 30000,
      source: 'desktop',
    });
  for (const day of ['2026-10-10', '2026-10-11'])
    await transcripts.upsert(owner, day, {
      text: 'four words in session',
      createdAt: Date.parse(`${day}T10:00Z`),
      durationMs: 60000,
      source: 'mobile',
    });
  const now = Date.parse('2026-10-11T12:00Z');
  const short = await analytics.get(owner, '7d', 'UTC', now),
    all = await analytics.get(owner, 'all', 'UTC', now);
  assert.deepEqual(short.streaks, { current: 2, longest: 10 });
  assert.deepEqual(all.streaks, short.streaks);
  assert.deepEqual(all.activity, short.activity);
  assert.equal(short.summary.activeDays, 2);
  assert.equal(short.summary.averageWordsPerMinute, 4);
  assert.equal(all.summary.dictations, 12);
  assert.ok(all.trend.days.length <= 120);
  assert.equal(
    all.trend.days.reduce((n, d) => n + d.words, 0),
    all.summary.totalWords,
  );
  assert.ok(Buffer.byteLength(JSON.stringify(all)) < 256000);
  const csv = await analytics.csv(owner, 'all', 'UTC', now);
  assert.match(csv, /2025-01-01,3,1,30000,6,all,UTC/);
  assert.match(csv, /2025-01-11,0,0,0,0,all,UTC/);
  assert.match(csv, /2026-10-11,4,1,60000,4,all,UTC/);
  await transcripts.remove(owner, '2026-10-11');
  const deleted = await analytics.get(owner, '30d', 'UTC', now);
  assert.equal(deleted.streaks.current, 1);
  assert.equal(deleted.summary.dictations, 1);
});

test('timezone validation rejects SQL-like input and long-history trend payloads stay bounded', async () => {
  const { analyticsQuerySchema } =
    await import('../apps/api/src/modules/analytics/analytics.validation');
  assert.equal(
    analyticsQuerySchema.safeParse({ timezone: 'Asia/Kolkata', range: 'all' }).success,
    true,
  );
  assert.equal(
    analyticsQuerySchema.safeParse({ timezone: "UTC'); DROP TABLE dictation;--" }).success,
    false,
  );
  assert.equal(analyticsQuerySchema.safeParse({ timezone: 'Mars/Olympus' }).success, false);
  const { trend } = await import('../apps/api/src/modules/analytics/analytics.utils');
  const data = trend([
    { date: '1970-01-01', dictations: 1, words: 100, durationMs: 60000, wordsPerMinute: 100 },
    { date: '2026-10-11', dictations: 1, words: 200, durationMs: 120000, wordsPerMinute: 100 },
  ]);
  assert.equal(data.bucket, 'year');
  assert.ok(data.days.length <= 120);
  assert.equal(
    data.days.reduce((n, d) => n + d.words, 0),
    300,
  );
  assert.equal(data.days[1]?.words, 0);
});

test('cleaned-only sync preserves existing remote originals and never creates new originals', async () => {
  const input = {
    text: 'Cleaned transcript',
    createdAt: 1,
    durationMs: 1000,
    source: 'mobile' as const,
  };
  await transcripts.upsert('alice', 'legacy-original', {
    ...input,
    originalText: 'Previously stored remote original',
  });
  await transcripts.upsert('alice', 'legacy-original', { ...input, text: 'Cleaned retry' });
  assert.equal(
    (await transcripts.get('alice', 'legacy-original')).originalText,
    'Previously stored remote original',
  );
  await transcripts.upsert('alice', 'new-cleaned', input);
  assert.equal((await transcripts.get('alice', 'new-cleaned')).originalText, undefined);
  await transcripts.remove('alice', 'legacy-original');
  await transcripts.remove('alice', 'new-cleaned');
});

test('account dictionary merges desktop/mobile changes and isolates accounts', async () => {
  const dictionary = createDictionaryService(db);
  assert.deepEqual((await dictionary.get('alice')).terms, []);
  await dictionary.update('alice', { base: [], terms: ['VoxType'] });
  await dictionary.update('alice', { base: [], terms: ['Deepgram'] });
  assert.deepEqual((await dictionary.get('alice')).terms, ['VoxType', 'Deepgram']);
  // Removing a word from an old view preserves an unseen addition from the other device.
  await dictionary.update('alice', { base: ['VoxType'], terms: [] });
  assert.deepEqual((await dictionary.get('alice')).terms, ['Deepgram']);
  await dictionary.update('alice', {
    base: ['VoxType', 'Deepgram'],
    terms: ['VoxType', 'Deepgram', 'नमस्ते'],
  });
  assert.deepEqual((await dictionary.get('alice')).terms, ['Deepgram', 'नमस्ते']);
  assert.deepEqual((await dictionary.get('bob')).terms, []);
  await dictionary.update('bob', { base: [], terms: ['Private'] });
  assert.deepEqual((await dictionary.get('alice')).terms, ['Deepgram', 'नमस्ते']);
});

test('dictionary migration is idempotent even after a word is deleted', async () => {
  const dictionary = createDictionaryService(db);
  const patch = {
    base: [],
    terms: ['  Legacy  ', 'legacy'],
    importId: '550e8400-e29b-41d4-a716-446655440000',
  };
  await dictionary.update('empty', patch);
  assert.deepEqual((await dictionary.get('empty')).terms, ['Legacy']);
  await dictionary.update('empty', { base: ['Legacy'], terms: [] });
  await dictionary.update('empty', patch);
  assert.deepEqual((await dictionary.get('empty')).terms, []);
});

test('dictionary concurrent updates do not lose words; capacity failure preserves data', async () => {
  const dictionary = createDictionaryService(db);
  await Promise.all(
    ['A', 'B', 'C'].map((term) => dictionary.update('empty', { base: [], terms: [term] })),
  );
  assert.deepEqual(new Set((await dictionary.get('empty')).terms), new Set(['A', 'B', 'C']));
  const full = Array.from({ length: 100 }, (_, i) => `term${i}`);
  await dictionary.update('empty', { base: ['A', 'B', 'C'], terms: full });
  await assert.rejects(
    dictionary.update('empty', { base: [], terms: ['overflow'] }),
    /dictionary is full/,
  );
  assert.deepEqual((await dictionary.get('empty')).terms, full);
  await assert.rejects(dictionary.update('empty', { base: [], terms: ['x'.repeat(101)] }));
  assert.deepEqual((await dictionary.get('empty')).terms, full);
});
