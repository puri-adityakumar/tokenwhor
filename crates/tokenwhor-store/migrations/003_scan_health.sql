create table source_scan_health (
  harness text primary key,
  last_successful_scan_at integer not null
);

insert into tw_migrations (version) values (3);
