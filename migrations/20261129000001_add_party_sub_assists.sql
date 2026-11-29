-- Sub assists of each team ("SUB" slots next to the main assist), by unique id like assist_id.
alter table user_parties add column if not exists sub_assist_ids bigint[] not null default '{}';
