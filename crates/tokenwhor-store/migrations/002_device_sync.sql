-- Local identity and privacy-reduced sync state. Raw history remains in the
-- original sessions table; downloaded snapshots are kept separately.
create table sync_meta (
  key text primary key,
  value text not null
);

insert into sync_meta (key, value) values ('local_device_id', lower(hex(randomblob(16))));
insert into sync_meta (key, value) values ('pull_cursor', '0');

create table sync_local_state (
  key text primary key,
  revision integer not null check (revision > 0),
  snapshot text
);

create table sync_outbox (
  key text primary key,
  revision integer not null check (revision > 0),
  snapshot text
);

create table sync_remote_sessions (
  device_id text not null,
  key text not null,
  revision integer not null,
  snapshot text,
  primary key (device_id, key)
);

create table sync_devices (
  id text primary key,
  name text not null,
  last_sync_at integer,
  revoked integer not null check (revoked in (0, 1))
);

insert into tw_migrations (version) values (2);
