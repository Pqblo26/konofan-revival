-- Daily dungeon challenges (DungeonChallenge, item 1): 3 a day for the weekly dungeon, reset at
-- midnight in Japan. One is spent on entering an area and one per skip.

create table if not exists user_dungeon_challenges
(
  user_id    bigint  not null primary key references users (id) on delete cascade,
  play_date  date    not null,
  used_count integer not null default 0
);
