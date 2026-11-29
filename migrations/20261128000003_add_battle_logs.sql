-- Battle logs the client uploads after some battles (Arena, event boss alone and in a room),
-- which used to be dropped. Kept for the admin panel; only the latest ones per kind are stored.
create table if not exists user_battle_logs
(
  id         bigserial   primary key,
  user_id    bigint      not null references users (id) on delete cascade,
  -- 'scorechallenge', 'marathon_single' or 'marathon_multi'
  kind       text        not null,
  event_id   integer,
  quest_id   integer,
  party_no   integer,
  room_no    integer,
  log        text        not null,
  created_at timestamptz not null default now()
);

create index if not exists ix_user_battle_logs_user_kind on user_battle_logs (user_id, kind, id desc);

-- The team that made each Arena best score, as the ranking's "best score team" shows it.
alter table user_score_challenge_best add column if not exists party jsonb;
