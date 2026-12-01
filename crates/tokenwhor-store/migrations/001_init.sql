-- tokenwhor local history. One database per machine, no devices, no RLS:
-- the file's permissions are the access control (0600 file, 0700 directory).
--
-- Column semantics follow the hosted schema (001_init.sql in the TS repo)
-- with the device dimension removed: sessions keep (harness, session_key,
-- data, observed_at) keyed by (harness, session_key); quotas keep
-- (quota_key, harness, data, observed_at) keyed by quota_key; the totals
-- summary is device_summaries reduced to a single row. `data` is JSON text,
-- the persisted whitelist of core/history-merge (storedSession/storedQuota).

create table tw_migrations (
  version integer primary key,
  applied_at integer not null default (unixepoch() * 1000)
);

create table sessions (
  harness text not null,
  session_key text not null,
  data text not null,
  observed_at integer not null,
  primary key (harness, session_key)
);

create table quotas (
  quota_key text primary key,
  harness text not null,
  data text not null,
  observed_at integer not null
);

-- Totals only, deliberately counts: no accounts, projects, titles or paths
-- (the TS device_summaries rule — every device could read every row; here
-- the row is what `sync` publishes to the backup and the CLI).
create table summary (
  id integer primary key check (id = 1),
  updated_at integer not null,
  data text not null
);

insert into tw_migrations (version) values (1);
