-- Transfer ID (Menu > Data Transfer): lets a second device (another emulator, or the same one
-- after reinstalling) log in to an existing account with an ID and a password.
--
-- One row per account. Issuing a new ID replaces the old one. The password is stored as a
-- salted SHA-256 hash, never in clear.

create table if not exists user_transfer_ids
(
  user_id       bigint primary key references users (id) on delete cascade,
  take_over_id  text        not null unique,
  password_salt text        not null,
  password_hash text        not null,
  created_at    timestamptz not null default now(),
  -- Last time a device logged in with it
  used_at       timestamptz null
);
