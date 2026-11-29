-- Assists the player owns (before, every assist at every level was sent as owned). One row per
-- assist; copies from the Assist Recruit raise the level up to the maximum (5).

create table if not exists user_assists (
  user_id bigint not null references users (id) on delete cascade,
  assist_id bigint not null,
  level integer not null default 1,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (user_id, assist_id)
);

-- Existing accounts keep the assists their teams have, at the level the team had. Teams stored
-- the assist_details id (assist_id * 100 + level) of any level; from now on they store the level 1
-- one, which is the assist's unique id (see src/api/assist.rs).
insert into user_assists (user_id, assist_id, level)
select user_id, assist_id / 100, max(assist_id % 100)::integer
from user_parties
where assist_id >= 100000000
group by user_id, assist_id / 100
on conflict do nothing;

update user_parties
set assist_id = assist_id - assist_id % 100 + 1
where assist_id >= 100000000;
