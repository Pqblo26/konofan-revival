//! Transfer ID (Menu > Data Transfer, and "Data Transfer" on the title screen).
//!
//! The account issues an ID and a password (`newid`); another device enters them on the title
//! screen (`idconfirm` shows whose account it is, `idlogin` links the device to it). Stored in
//! `user_transfer_ids` (migration 20261128000001). Unlike the original game, the ID keeps working
//! after a transfer and the old device stays logged in, so the same account can be played from
//! more than one emulator.

use std::sync::Arc;

use anyhow::Context;
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::{info, warn};

use crate::call::{CallCustom, CallResponse, STATUS_LOGIN_TRANSFER_SAME, STATUS_LOGIN_TRANSFER_WRONG_KEY};
use crate::extractor::Params;
use crate::handler::{IntoHandlerResponse, Unsigned};
use crate::user::id::UserId;
use crate::user::progress::PlayerProgress;
use crate::user::session::Session;
use crate::user::uuid::UserUuid;
use crate::AppState;

/// Characters of a generated ID: upper case letters and digits without the ones easy to mix up
/// (0/O, 1/I/L).
const ID_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const ID_LENGTH: usize = 8;

fn new_take_over_id() -> String {
  let mut rng = rand::rng();
  (0..ID_LENGTH)
    .map(|_| ID_ALPHABET[rng.random_range(0..ID_ALPHABET.len())] as char)
    .collect()
}

fn hash_password(salt: &str, password: &str) -> String {
  let mut hasher = Sha256::new();
  hasher.update(salt.as_bytes());
  hasher.update(b":");
  hasher.update(password.as_bytes());
  const_hex::encode(hasher.finalize())
}

/// IDs are typed by hand: ignore case and surrounding spaces.
fn normalize_id(take_over_id: &str) -> String {
  take_over_id.trim().to_uppercase()
}

/// The account a transfer ID and password belong to, if both are right.
async fn find_account(
  client: &deadpool_postgres::Client,
  take_over_id: &str,
  password: &str,
) -> anyhow::Result<Option<UserId>> {
  #[rustfmt::skip]
  let row = client.query_opt(/* language=postgresql */ r#"
    select user_id, password_salt, password_hash from user_transfer_ids where take_over_id = $1
  "#, &[&normalize_id(take_over_id)]).await.context("failed to read transfer ids (migration 20261128000001 applied?)")?;
  Ok(row.and_then(|row| {
    let salt: String = row.get(1);
    let hash: String = row.get(2);
    (hash_password(&salt, password) == hash).then(|| row.get(0))
  }))
}

#[derive(Debug, Serialize)]
pub struct IdConfirm {
  pub name: String,
  pub lv: i32,
  pub user_no: String,
}

impl CallCustom for IdConfirm {}

#[derive(Debug, Deserialize)]
pub struct IdConfirmRequest {
  pub take_over_id: String,
  pub password: String,
}

fn wrong_key() -> CallResponse<IdConfirm> {
  CallResponse::new_custom(
    STATUS_LOGIN_TRANSFER_WRONG_KEY,
    Box::new(IdConfirm {
      name: String::new(),
      lv: 0,
      user_no: String::new(),
    }),
  )
}

/// Title screen: shows the name and rank of the account before transferring it.
pub async fn id_confirm(state: Arc<AppState>, Params(params): Params<IdConfirmRequest>) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let Some(user_id) = find_account(&client, &params.take_over_id, &params.password).await? else {
    warn!(take_over_id = %params.take_over_id, "transfer id or password wrong");
    return Ok(Unsigned(wrong_key()));
  };

  #[rustfmt::skip]
  let username: Option<String> = client
    .query_one(/* language=postgresql */ r#"select username from users where id = $1"#, &[&user_id])
    .await
    .context("failed to read the account name")?
    .get(0);
  let rank = PlayerProgress::load(&client, user_id).await?.rank;
  info!(%user_id, ?username, rank, "transfer id confirmed");

  Ok(Unsigned(CallResponse::new_success(Box::new(IdConfirm {
    name: username.unwrap_or_default(),
    lv: rank,
    user_no: user_id.to_string(),
  }))))
}

#[derive(Debug, Deserialize)]
pub struct PrepareSetMigrationRequest {
  pub uuid: String,
}

#[derive(Debug, Serialize)]
pub struct PrepareSetMigration {
  pub user_key: String,
}

impl CallCustom for PrepareSetMigration {}

/// Part of linking a Google/Apple account, which needs their servers: never works locally.
pub async fn prepare_set_migration(Params(params): Params<PrepareSetMigrationRequest>) -> impl IntoHandlerResponse {
  info!(
    ?params,
    "prepare_set_migration: account linking is not available on a local server"
  );

  Unsigned(PrepareSetMigration {
    user_key: "ffffffffffffffffffffffffffffffee".to_string(),
  })
}

// See [Wonder_Api_NewidcheckResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct NewIdCheck {
  pub check: i32,
}

impl CallCustom for NewIdCheck {}

pub async fn new_id_check() -> impl IntoHandlerResponse {
  Unsigned(NewIdCheck { check: 0 })
}

// See [Wonder_Api_NewidResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct NewId {
  pub take_over_id: String,
}

impl CallCustom for NewId {}

#[derive(Debug, Deserialize)]
pub struct NewIdRequest {
  pub newpassword: String,
}

/// Menu > Data Transfer: issues a new ID with the password typed (the old ID stops working).
pub async fn new_id(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(request): Params<NewIdRequest>,
) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let salt = const_hex::encode(rand::random::<[u8; 16]>());
  let hash = hash_password(&salt, &request.newpassword);

  // A clash with another account's ID is very unlikely (31^8), but just try again
  for _ in 0..10 {
    let take_over_id = new_take_over_id();
    #[rustfmt::skip]
    let saved = client.execute(/* language=postgresql */ r#"
      insert into user_transfer_ids (user_id, take_over_id, password_salt, password_hash)
      values ($1, $2, $3, $4)
      on conflict (user_id) do update
        set take_over_id = excluded.take_over_id, password_salt = excluded.password_salt,
            password_hash = excluded.password_hash, created_at = now(), used_at = null
    "#, &[&session.user_id, &take_over_id, &salt, &hash]).await;
    match saved {
      Ok(_) => {
        info!(user_id = %session.user_id, %take_over_id, "transfer id issued");
        return Ok(Unsigned(NewId { take_over_id }));
      }
      Err(error) if error.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) => continue,
      Err(error) => return Err(error).context("failed to save the transfer id (migration 20261128000001 applied?)"),
    }
  }
  anyhow::bail!("could not find a free transfer id")
}

// See [Wonder_Api_IdloginResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct IdLogin {
  pub user_key: String,
  pub rule_ver: String,
  pub capture: String,
  pub user_no: String,
}

impl CallCustom for IdLogin {}

#[derive(Debug, Deserialize)]
pub struct IdLoginRequest {
  pub take_over_id: String,
  pub password: String,
  pub uuid: String,
}

/// Title screen, after `idconfirm`: links this device to the account, so the next `login` with
/// its uuid enters it.
pub async fn id_login(state: Arc<AppState>, Params(params): Params<IdLoginRequest>) -> impl IntoHandlerResponse {
  let uuid = params
    .uuid
    .parse::<UserUuid>()
    .map_err(|error| anyhow::anyhow!("bad uuid: {error}"))?;
  let token = uuid.to_string();
  let client = state.get_database_client().await?;
  let empty = |status| {
    CallResponse::new_custom(
      status,
      Box::new(IdLogin {
        user_key: String::new(),
        rule_ver: String::new(),
        capture: String::new(),
        user_no: String::new(),
      }),
    )
  };

  let Some(user_id) = find_account(&client, &params.take_over_id, &params.password).await? else {
    warn!(take_over_id = %params.take_over_id, "transfer id or password wrong");
    return Ok(Unsigned(empty(STATUS_LOGIN_TRANSFER_WRONG_KEY)));
  };

  #[rustfmt::skip]
  let current: Option<UserId> = client
    .query_opt(/* language=postgresql */ r#"select user_id from user_devices where token = $1"#, &[&token])
    .await
    .context("failed to read the device")?
    .map(|row| row.get(0));
  if current == Some(user_id) {
    info!(%user_id, "transfer to the account this device already uses");
    return Ok(Unsigned(empty(STATUS_LOGIN_TRANSFER_SAME)));
  }

  // The account this device used before (if any) stays in the database, only unlinked
  #[rustfmt::skip]
  client.execute(/* language=postgresql */ r#"
    insert into user_devices (user_id, token, last_used) values ($1, $2, now())
    on conflict (token) do update set user_id = excluded.user_id, last_used = now()
  "#, &[&user_id, &token]).await.context("failed to link the device")?;
  #[rustfmt::skip]
  client.execute(/* language=postgresql */ r#"
    update user_transfer_ids set used_at = now() where user_id = $1
  "#, &[&user_id]).await.context("failed to mark the transfer id as used")?;

  let session = Arc::new(Session::new(user_id, Some(token)));
  session.rotate_user_key();
  state.sessions.lock().unwrap().insert(session.user_id, session.clone());
  info!(%user_id, previous = ?current, "device linked by transfer id");

  Ok(Unsigned(CallResponse::new_success(Box::new(IdLogin {
    user_key: const_hex::encode(session.user_key.lock().unwrap().expect("no user key")),
    // From "system" master
    rule_ver: "3".to_string(),
    capture: String::new(),
    user_no: user_id.to_string(),
  }))))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn ids_and_passwords() {
    let id = new_take_over_id();
    assert_eq!(id.len(), ID_LENGTH);
    assert!(id.bytes().all(|c| ID_ALPHABET.contains(&c)));
    assert_eq!(normalize_id(" abcd2345 "), "ABCD2345");
    assert_eq!(hash_password("salt", "pw"), hash_password("salt", "pw"));
    assert_ne!(hash_password("salt", "pw"), hash_password("other", "pw"));
  }
}
