-- The relay's D1 schema: Better Auth's tables, the computers and pairings of remote control (docs/remote.md), the
-- live time each account used a day, and the rate limit counts (src/limits.ts).
-- Relay timestamps are Unix milliseconds unless named otherwise; Better Auth dates are ISO 8601 text
-- (rateLimit.lastRequest is Unix ms); limit_* use Unix seconds and hours, as in Relua.

-- ---------------------------------------------------------------------------
-- Better Auth 1.7 (emailOTP, bearer, deviceAuthorization, custom rateLimit)

create table "user" (
  "id" text not null primary key,
  "name" text not null,
  "email" text not null unique,
  "emailVerified" integer not null,
  "image" text,
  "createdAt" date not null,
  "updatedAt" date not null
);
create index "user_lower_email_idx" on "user" (lower("email"));

create table "session" (
  "id" text not null primary key,
  "expiresAt" date not null,
  "token" text not null unique,
  "createdAt" date not null,
  "updatedAt" date not null,
  "ipAddress" text,
  "userAgent" text,
  "userId" text not null references "user" ("id") on delete cascade
);
create index "session_userId_idx" on "session" ("userId");
create index "session_expiresAt_idx" on "session" ("expiresAt");

create table "account" (
  "id" text not null primary key,
  "accountId" text not null,
  "providerId" text not null,
  "userId" text not null references "user" ("id") on delete cascade,
  "accessToken" text,
  "refreshToken" text,
  "idToken" text,
  "accessTokenExpiresAt" date,
  "refreshTokenExpiresAt" date,
  "scope" text,
  "password" text,
  "createdAt" date not null,
  "updatedAt" date not null
);
create index "account_userId_idx" on "account" ("userId");

create table "verification" (
  "id" text not null primary key,
  "identifier" text not null,
  "value" text not null,
  "expiresAt" date not null,
  "createdAt" date not null,
  "updatedAt" date not null
);
create index "verification_identifier_idx" on "verification" ("identifier");
create index "verification_expiresAt_idx" on "verification" ("expiresAt");

create table "deviceCode" (
  "id" text not null primary key,
  "deviceCode" text not null unique,
  "userCode" text not null unique,
  "userId" text,
  "expiresAt" date not null,
  "status" text not null,
  "lastPolledAt" date,
  "pollingInterval" integer,
  "clientId" text,
  "scope" text
);
create index "deviceCode_expiresAt_idx" on "deviceCode" ("expiresAt");
create index "deviceCode_userId_idx" on "deviceCode" ("userId");

create table "rateLimit" (
  "id" text not null primary key,
  "key" text not null unique,
  "count" integer not null,
  "lastRequest" bigint not null
);
create index "rateLimit_lastRequest_idx" on "rateLimit" ("lastRequest");

-- ---------------------------------------------------------------------------
-- Captured emails (EMAIL_MODE=capture, local only: wrangler.test.jsonc). Pruned after a day.

create table outbox (
  id integer primary key autoincrement,
  recipient text not null,
  subject text not null,
  body text not null,
  created_at integer not null
);
create index outbox_created_at_idx on outbox (created_at);

-- ---------------------------------------------------------------------------
-- Remote control (docs/remote.md "Accounts")

-- A computer, by the Ed25519 public key of its engine. The same key again under the same account is the same device.
create table device (
  id text primary key,
  user_id text not null references "user" ("id") on delete cascade,
  public_key text not null,
  name text not null,
  created_at integer not null,
  unique (user_id, public_key)
);

-- A pairing of one computer and one phone, and the room they meet in. Made unclaimed, with the hash of its claim and
-- five minutes to be claimed; claimed once, by the phone's Ed25519 public key. A revoked pairing keeps its row for a
-- day (cron.ts), so a revocation that could not reach the room can be told to it again.
create table pairing (
  id text primary key,
  user_id text not null references "user" ("id") on delete cascade,
  device_id text not null references device (id) on delete cascade,
  claim_hash text not null,
  expires_at integer not null,
  phone_key text,
  phone_name text,
  claimed_at integer,
  revoked_at integer
);
create index pairing_user_idx on pairing (user_id, revoked_at);
create index pairing_device_idx on pairing (device_id);
create index pairing_open_idx on pairing (expires_at) where phone_key is null and revoked_at is null;
create index pairing_revoked_idx on pairing (revoked_at) where revoked_at is not null;

-- Rooms still to be told that their pairing is gone. Without a reference to the pairing, so a deleted account's rows
-- stay until each room is told (deletion.ts, cron.ts).
create table room_revoke (
  pairing_id text primary key,
  created_at integer not null
) without rowid;

-- The live time an account used in one UTC day (day = Unix ms / 86400000, floored), in ms, written by its rooms about
-- once a minute of live time (room.ts). Pruned after two days.
create table live_day (
  user_id text not null references "user" ("id") on delete cascade,
  day integer not null,
  ms integer not null,
  primary key (user_id, day)
) without rowid;
create index live_day_day_idx on live_day (day);

-- ---------------------------------------------------------------------------
-- Bucketed rate limits & O(1) short cooldown locks (src/limits.ts)
-- `who` is always `<kind>:<base64url(HMAC-SHA256)>`, never a raw email or IP.

create table limit_bucket (
  who text not null,
  bucket integer not null,
  count integer not null,
  primary key (who, bucket)
) without rowid;
create index limit_bucket_bucket_idx on limit_bucket (bucket);

create table limit_lock (
  who text primary key,
  until integer not null
) without rowid;
create index limit_lock_until_idx on limit_lock (until);
