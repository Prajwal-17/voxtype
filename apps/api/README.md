# VoxType API

Cloudflare Workers API built with Hono, D1, Drizzle, and Better Auth. Handles Google
sign-in, transcript sync, analytics, and speech credentials. Provider keys stay here.

## Setup

Install dependencies using the [workspace setup](../../README.md#quick-start).
Copy [`.dev.vars.example`](.dev.vars.example) to `apps/api/.dev.vars` and fill in
the Better Auth, Deepgram, and OpenCode secrets. Google credentials are required
only for production. Transcript cleanup uses
OpenCode Go's DeepSeek V4.1 Flash 1017 (`deepseek-v4.1-flash`) with reasoning
disabled via `reasoning_effort: "none"`.

Cleanup calls OpenCode at
`https://opencode.ai/inference/go/openai/v1/chat/completions`. Set
`OPENCODE_API_KEY` to an OpenCode Console API key (`oc_sk_...`) from a workspace
on a Go plan. Requests send a stable `x-opencode-session` header, which Go
requires.

Keep local `API_URL` and `AUTH_URL` set to `http://localhost:8787` in
`apps/api/wrangler.jsonc`. Local development accepts any valid email address at
`POST /api/local-auth/sign-in` and issues a normal signed session. Both the
configured API URL and request URL must use a loopback host; this endpoint returns
404 in production and through public development tunnels.

## Development

Run from the repository root:

```sh
pnpm exec turbo run db:migrate:local --filter=@voxtype/api
pnpm exec turbo run dev --filter=@voxtype/api
```

Starts the API at `http://localhost:8787` with local D1 data. Reapply migrations
after schema changes. Enter an email in VoxType Dev to sign in. Speech services
require internet access.

Account sessions last 90 days. Authenticated API activity renews an unexpired session
at most once per day, so regular use keeps the existing desktop/mobile bearer valid.
Expired or revoked sessions require signing in again: email entry locally, Google
OAuth in production.

## Production

Configure the `production` environment in `wrangler.jsonc` with your D1 database,
API/auth URLs, allowed email, and client origins. Add production Worker secrets
matching `.dev.vars.example` and register the production OAuth callback. Apply
production migrations before deploying; both operations target `--env production`.

Apply migration `0005` and deploy the API before distributing clients that use
incremental history sync. Existing clients continue to use the history endpoint;
updated clients require the changes endpoint. Each device reconciles its history
once, then stores an account- and server-specific cursor and downloads only later
changes. Database triggers append change records atomically with transcript writes
and deletions; keep these triggers when modifying or rebuilding the dictation table.
Change records contain IDs and sequence numbers, not transcript text, and are
removed with the account. They are retained so devices can sync after being offline
for any length of time.
