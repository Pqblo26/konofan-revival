//! Reference: https://youtu.be/b2S0_Q12axI and https://youtu.be/MQ9VOLhVRbE
//!
//! Assists the player owns are kept in `user_assists` (one row per assist, with its level 1-5).
//! The client knows an owned assist by:
//! - `item_id`: its `assist_details` id, i.e. the assist at its level (`assist_id * 100 + level`),
//! - `uniqid`: fixed per assist, the level 1 `assist_details` id (`assist_id * 100 + 1`). Teams
//!   store this one (`main_assist_unique_id`), so a level up does not break them.

use crate::api::master_all::get_master_manager;
use crate::api::{RemoteData, RemoteDataCommand, RemoteDataItemType};
use crate::call::{CallCustom, CallResponse};
use crate::database::QueryExecutor;
use crate::api::smith_cost::Cost;
use crate::extractor::Params;
use crate::handler::{IntoHandlerResponse, Signed, Unsigned};
use crate::user::session::Session;
use crate::user::wallet::Wallet;
use crate::AppState;
use serde::Deserialize;
use std::sync::Arc;
use crate::item::UpdateItemCountBy;
use crate::blob::IntoRemoteData;
use crate::user::id::UserId;
use anyhow::Context;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;
use tracing::{info, warn};

/// Assist Medals ("Assist Medal Exchange"), given for copies past the maximum level.
pub const ASSIST_MEDAL_ID: i64 = 500811;

/// One assist of the master (`assist`).
#[derive(Debug, Clone)]
pub struct AssistInfo {
  pub id: i64,
  pub rare: i32,
  /// 0 = from the Assist Recruit, 1 = crafted ("Crafting Assist") and upgraded with materials
  pub kind: i32,
  pub display_start: String,
  pub max_level: i32,
}

fn int(row: &Value, key: &str) -> i64 {
  row[key].as_str().and_then(|value| value.parse().ok()).unwrap_or(0)
}

/// Every assist of the master, by id.
pub fn assists() -> &'static HashMap<i64, AssistInfo> {
  static ASSISTS: OnceLock<HashMap<i64, AssistInfo>> = OnceLock::new();
  ASSISTS.get_or_init(|| {
    let masters = get_master_manager();
    let mut max_level = HashMap::<i64, i32>::new();
    for row in masters.get_master("assist_details").iter() {
      let level = max_level.entry(int(row, "assist_id")).or_insert(1);
      *level = (*level).max(int(row, "lv") as i32);
    }
    masters
      .get_master("assist")
      .iter()
      .map(|row| {
        let id = int(row, "id");
        let info = AssistInfo {
          id,
          rare: int(row, "rare") as i32,
          kind: int(row, "type") as i32,
          display_start: row["display_start"].as_str().unwrap_or("").to_string(),
          max_level: max_level.get(&id).copied().unwrap_or(1),
        };
        (id, info)
      })
      .collect()
  })
}

pub fn details_id(assist_id: i64, level: i32) -> i64 {
  assist_id * 100 + level as i64
}

pub fn unique_id(assist_id: i64) -> i64 {
  details_id(assist_id, 1)
}

/// The assist of an `assist_details` id or a unique id (both are `assist_id * 100 + level`).
pub fn assist_of(id: i64) -> i64 {
  id / 100
}

/// Medals for one copy of an assist past its maximum level (`assist_medal_rate`).
pub fn medals_per_copy(rare: i32) -> i32 {
  get_master_manager()
    .get_master("assist_medal_rate")
    .iter()
    .find(|row| int(row, "rare") == rare as i64)
    .map(|row| int(row, "medal_rate") as i32)
    .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnedAssist {
  pub assist_id: i64,
  pub level: i32,
}

impl OwnedAssist {
  pub fn details_id(&self) -> i64 {
    details_id(self.assist_id, self.level)
  }

  pub fn unique_id(&self) -> i64 {
    unique_id(self.assist_id)
  }
}

impl IntoRemoteData for OwnedAssist {
  /// `UserParamNew` with the same `uniqid` replaces the assist the client had (as with weapons
  /// after an upgrade).
  fn into_remote_data(self) -> Vec<RemoteData> {
    vec![RemoteData {
      cmd: RemoteDataCommand::UserParamNew as i32,
      uid: None,
      item_type: RemoteDataItemType::Assist.into(),
      item_id: self.details_id(),
      item_num: 1,
      uniqid: self.unique_id() as i32,
      lv: self.level,
      tag: String::from(""),
      member_parameter: None,
      character_parameter: None,
      is_trial: None,
    }]
  }
}

/// Removes an assist at a level from what the client has.
fn delete_remote(owned: OwnedAssist) -> RemoteData {
  RemoteData {
    cmd: RemoteDataCommand::UserParamDelete as i32,
    uid: None,
    item_type: RemoteDataItemType::Assist.into(),
    item_id: owned.details_id(),
    item_num: 1,
    uniqid: owned.unique_id() as i32,
    lv: 0,
    tag: String::from("-"),
    member_parameter: None,
    character_parameter: None,
    is_trial: None,
  }
}

/// The assists the player owns.
pub async fn load_owned<'a>(executor: impl Into<QueryExecutor<'a>>, user_id: UserId) -> anyhow::Result<Vec<OwnedAssist>> {
  let executor = executor.into();
  #[rustfmt::skip]
  let rows = executor.client().query(/* language=postgresql */ r#"
    select assist_id, level from user_assists where user_id = $1 order by assist_id
  "#, &[&user_id]).await.context("failed to read assists")?;
  Ok(
    rows
      .iter()
      .map(|row| OwnedAssist { assist_id: row.get(0), level: row.get(1) })
      .collect(),
  )
}

/// What one copy of an assist did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistGrant {
  /// First copy: level 1
  New(OwnedAssist),
  /// A copy of one already owned: one level more
  LevelUp(OwnedAssist),
  /// Already at its maximum level: this many Assist Medals instead
  Medals(i32),
}

/// Gives one copy of an assist (gacha, presents, rewards). Copies of an owned assist raise its
/// level, and past the maximum they become Assist Medals.
pub async fn grant_assist(
  transaction: &deadpool_postgres::Transaction<'_>,
  user_id: UserId,
  assist_id: i64,
) -> anyhow::Result<(AssistGrant, Vec<RemoteData>)> {
  let info = assists().get(&assist_id).with_context(|| format!("unknown assist {assist_id}"))?;
  #[rustfmt::skip]
  let level: Option<i32> = transaction.query_opt(/* language=postgresql */ r#"
    select level from user_assists where user_id = $1 and assist_id = $2 for update
  "#, &[&user_id, &assist_id]).await.context("failed to read assist")?.map(|row| row.get(0));

  let grant = match level {
    None => AssistGrant::New(OwnedAssist { assist_id, level: 1 }),
    Some(level) if level < info.max_level => AssistGrant::LevelUp(OwnedAssist { assist_id, level: level + 1 }),
    Some(_) => AssistGrant::Medals(medals_per_copy(info.rare)),
  };
  let remote = match grant {
    AssistGrant::New(owned) | AssistGrant::LevelUp(owned) => {
      #[rustfmt::skip]
      transaction.execute(/* language=postgresql */ r#"
        insert into user_assists (user_id, assist_id, level) values ($1, $2, $3)
        on conflict (user_id, assist_id) do update set level = excluded.level, updated_at = now()
      "#, &[&user_id, &assist_id, &owned.level]).await.context("failed to save assist")?;
      let mut remote = Vec::new();
      if let AssistGrant::LevelUp(_) = grant {
        // UserParamNew adds an entry even when the uniqid is already there, and two entries of
        // one assist make the next Assist Recruit fail in the client (it builds a dictionary
        // assist -> level with Add): the previous level goes first
        remote.push(delete_remote(OwnedAssist { assist_id, level: owned.level - 1 }));
      }
      remote.extend(owned.into_remote_data());
      remote
    }
    AssistGrant::Medals(0) => Vec::new(),
    AssistGrant::Medals(medals) => {
      let update = UpdateItemCountBy::new(transaction).await?;
      update
        .run(user_id, (RemoteDataItemType::ExchangeMedal, ASSIST_MEDAL_ID), medals)
        .await?
        .into_remote_data()
    }
  };
  info!(%user_id, assist_id, ?grant, "granted assist");
  Ok((grant, remote))
}

/// Opening Team. The assists already came with the login (and every change since with its own
/// response): sending them again would add a second entry of each in the client, which breaks the
/// Assist Recruit (see [grant_assist]).
pub async fn assist_make_notice() -> impl IntoHandlerResponse {
  Ok(Unsigned(CallResponse::new_success_empty()))
}

/// The assists the player owns, as remote data. Also sent at login: otherwise a team's assist
/// shows empty before opening Team (where the game asks `assist_make_notice`).
pub async fn owned_assists_remote<'a>(
  executor: impl Into<QueryExecutor<'a>>,
  user_id: UserId,
) -> anyhow::Result<Vec<RemoteData>> {
  Ok(
    load_owned(executor, user_id)
      .await?
      .into_iter()
      .filter(|owned| assists().contains_key(&owned.assist_id))
      .flat_map(|owned| owned.into_remote_data())
      .collect(),
  )
}

// See [Wonder_Api_AssistMakeListResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct AssistMakeList {
  /// The level 1 `assist_details` of the assists the Make panel offers
  pub assist_detail_id_list: Vec<i64>,
}

impl CallCustom for AssistMakeList {}

/// Whether a crafted assist can be made: released in the global master (collaboration assists,
/// dated in the 2120s there, are left out, as in the Assist Recruit).
fn makeable(info: &AssistInfo) -> bool {
  info.kind == 1 && master_year(&info.display_start).is_some_and(|year| year < 2100)
}

fn master_year(value: &str) -> Option<i32> {
  value.split(['/', ' ']).next()?.parse().ok()
}

/// Opening Team > Assist > Make: every crafted assist ("Crafting Assist", `assist.type` 1). The
/// client marks the ones already made (`ListData.Maked`) from its own data.
pub async fn assist_make_list(session: Arc<Session>) -> impl IntoHandlerResponse {
  let mut list = assists()
    .values()
    .filter(|info| makeable(info))
    .map(|info| unique_id(info.id))
    .collect::<Vec<_>>();
  list.sort();
  Ok(Signed(AssistMakeList { assist_detail_id_list: list }, session))
}

/// Materials and Eris of a row of `assist` (making) or `assist_details` (next level).
fn row_cost(row: &Value) -> (Cost, i64) {
  let mut cost = Cost::new();
  for n in 1..=5 {
    let item_type = int(row, &format!("item_type{n}")) as i32;
    let item_id = int(row, &format!("material{n}"));
    let num = int(row, &format!("num{n}")) as i32;
    if item_type != 0 && num > 0 {
      *cost.entry((item_type, item_id)).or_default() += num;
    }
  }
  (cost, int(row, "money"))
}

fn assist_row(assist_id: i64) -> Option<&'static Value> {
  let id = assist_id.to_string();
  get_master_manager().get_master("assist").iter().find(|row| row["id"].as_str() == Some(id.as_str()))
}

fn details_row(assist_id: i64, level: i32) -> Option<&'static Value> {
  let id = details_id(assist_id, level).to_string();
  get_master_manager()
    .get_master("assist_details")
    .iter()
    .find(|row| row["id"].as_str() == Some(id.as_str()))
}

/// Pays `cost` and `money`: the remote data of what was spent, or `None` if the player is short.
async fn pay_cost(
  transaction: &deadpool_postgres::Transaction<'_>,
  user_id: UserId,
  cost: &Cost,
  money: i64,
) -> anyhow::Result<Option<Vec<RemoteData>>> {
  let mut wallet = Wallet::load(transaction, user_id).await?;
  let Some(mut paid) = crate::api::smith_cost::pay(transaction, user_id, &mut wallet, cost, money).await? else {
    return Ok(None);
  };
  wallet.save(transaction, user_id).await?;
  if money > 0 {
    // Only the Eris spent, as a delta (as when crafting equipment)
    paid.push(crate::api::smith_cost::spend_money(money));
  }
  Ok(Some(paid))
}

/// Saves an assist at a new level and tells the client (the previous level goes first, see
/// [grant_assist]).
async fn save_level(
  transaction: &deadpool_postgres::Transaction<'_>,
  user_id: UserId,
  previous: Option<OwnedAssist>,
  owned: OwnedAssist,
) -> anyhow::Result<Vec<RemoteData>> {
  #[rustfmt::skip]
  transaction.execute(/* language=postgresql */ r#"
    insert into user_assists (user_id, assist_id, level) values ($1, $2, $3)
    on conflict (user_id, assist_id) do update set level = excluded.level, updated_at = now()
  "#, &[&user_id, &owned.assist_id, &owned.level]).await.context("failed to save assist")?;
  let mut remote = Vec::new();
  if let Some(previous) = previous {
    remote.push(delete_remote(previous));
  }
  remote.extend(owned.into_remote_data());
  Ok(remote)
}

async fn owned_level(
  transaction: &deadpool_postgres::Transaction<'_>,
  user_id: UserId,
  assist_id: i64,
) -> anyhow::Result<Option<i32>> {
  #[rustfmt::skip]
  let level = transaction.query_opt(/* language=postgresql */ r#"
    select level from user_assists where user_id = $1 and assist_id = $2 for update
  "#, &[&user_id, &assist_id]).await.context("failed to read assist")?.map(|row| row.get(0));
  Ok(level)
}

/// A failed request: the client shows its error dialog and keeps what it had.
fn failed() -> CallResponse<()> {
  let mut response = CallResponse::new_success_empty();
  response.status = 1;
  response
}

// body={"assist_detail_id": "2001400101"}
#[derive(Debug, Deserialize)]
pub struct AssistMakeRequest {
  /// Level 1 `assist_details` id of the assist to make
  pub assist_detail_id: i64,
}

/// Make > Make: pays the `assist` row's materials and Eris and gives the assist at level 1.
pub async fn assist_make(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<AssistMakeRequest>,
) -> impl IntoHandlerResponse {
  let assist_id = assist_of(params.assist_detail_id);
  let Some(info) = assists().get(&assist_id).filter(|info| info.kind == 1) else {
    warn!(?params, "not a crafted assist");
    return Ok(Signed(failed(), session));
  };
  let row = assist_row(info.id).context("missing assist row")?;

  let mut client = state.get_database_client().await?;
  let transaction = client.transaction().await.context("failed to start transaction")?;
  if owned_level(&transaction, session.user_id, assist_id).await?.is_some() {
    warn!(?params, "assist already made");
    return Ok(Signed(failed(), session));
  }
  let (cost, money) = row_cost(row);
  let Some(paid) = pay_cost(&transaction, session.user_id, &cost, money).await? else {
    warn!(?params, ?cost, money, "not enough to make assist");
    return Ok(Signed(failed(), session));
  };
  let mut response = CallResponse::new_success_empty();
  response
    .remote
    .extend(save_level(&transaction, session.user_id, None, OwnedAssist { assist_id, level: 1 }).await?);
  response.remote.extend(paid);
  transaction.commit().await.context("failed to commit transaction")?;
  info!(user_id = %session.user_id, assist_id, ?cost, money, "made assist");
  Ok(Signed(response, session))
}

// body={"user_assist_id": "2001400101"}
#[derive(Debug, Deserialize)]
pub struct AssistMakeLevelUpRequest {
  /// Unique id of the owned assist (`assist_id * 100 + 1`)
  pub user_assist_id: i64,
}

/// Power Up of a crafted assist: pays the next level's `assist_details` materials and Eris.
pub async fn assist_make_level_up(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<AssistMakeLevelUpRequest>,
) -> impl IntoHandlerResponse {
  let assist_id = assist_of(params.user_assist_id);
  let mut client = state.get_database_client().await?;
  let transaction = client.transaction().await.context("failed to start transaction")?;
  let Some(level) = owned_level(&transaction, session.user_id, assist_id).await? else {
    warn!(?params, "assist not owned");
    return Ok(Signed(failed(), session));
  };
  let Some(next) = details_row(assist_id, level + 1) else {
    warn!(?params, level, "assist at its maximum level");
    return Ok(Signed(failed(), session));
  };
  let (cost, money) = row_cost(next);
  let Some(paid) = pay_cost(&transaction, session.user_id, &cost, money).await? else {
    warn!(?params, ?cost, money, "not enough to level up assist");
    return Ok(Signed(failed(), session));
  };
  let previous = OwnedAssist { assist_id, level };
  let owned = OwnedAssist { assist_id, level: level + 1 };
  let mut response = CallResponse::new_success_empty();
  response.remote.extend(save_level(&transaction, session.user_id, Some(previous), owned).await?);
  response.remote.extend(paid);
  transaction.commit().await.context("failed to commit transaction")?;
  info!(user_id = %session.user_id, assist_id, level = owned.level, ?cost, money, "levelled up crafted assist");
  Ok(Signed(response, session))
}

/// Assist Upgrade Material (item type 37) a Recruit assist uses per level: id 4 for the highest
/// rarity, id 3 for the rest (`AssistMakePowerUpPanel.ListData.GetUseMaterials`).
pub fn upgrade_material(rare: i32) -> i64 {
  let max_rare = assists().values().map(|info| info.rare).max().unwrap_or(4);
  if rare >= max_rare { 4 } else { 3 }
}

// body={"user_assist_id": "1134410001", "num": "2"}
#[derive(Debug, Deserialize)]
pub struct AssistLevelUpRequest {
  /// Unique id of the owned assist (`assist_id * 100 + 1`)
  pub user_assist_id: i64,
  /// Levels to add, one Assist Upgrade Material each
  pub num: i32,
}

/// Power Up of a Recruit assist: `num` levels for `num` Assist Upgrade Materials.
pub async fn assist_level_up(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<AssistLevelUpRequest>,
) -> impl IntoHandlerResponse {
  let assist_id = assist_of(params.user_assist_id);
  let Some(info) = assists().get(&assist_id) else {
    warn!(?params, "unknown assist");
    return Ok(Signed(failed(), session));
  };
  let mut client = state.get_database_client().await?;
  let transaction = client.transaction().await.context("failed to start transaction")?;
  let Some(level) = owned_level(&transaction, session.user_id, assist_id).await? else {
    warn!(?params, "assist not owned");
    return Ok(Signed(failed(), session));
  };
  let num = params.num.clamp(0, info.max_level - level);
  if num == 0 {
    warn!(?params, level, "nothing to level up");
    return Ok(Signed(failed(), session));
  }
  let cost = Cost::from([((RemoteDataItemType::AssistMaterial.into(), upgrade_material(info.rare)), num)]);
  let Some(paid) = pay_cost(&transaction, session.user_id, &cost, 0).await? else {
    warn!(?params, ?cost, "not enough materials to level up assist");
    return Ok(Signed(failed(), session));
  };
  let previous = OwnedAssist { assist_id, level };
  let owned = OwnedAssist { assist_id, level: level + num };
  let mut response = CallResponse::new_success_empty();
  response.remote.extend(save_level(&transaction, session.user_id, Some(previous), owned).await?);
  response.remote.extend(paid);
  transaction.commit().await.context("failed to commit transaction")?;
  info!(user_id = %session.user_id, assist_id, level = owned.level, ?cost, "levelled up assist");
  Ok(Signed(response, session))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn ids_round_trip() {
    assert_eq!(details_id(11344100, 3), 1134410003);
    assert_eq!(unique_id(20014008), 2001400801);
    assert!(unique_id(20014008) < i32::MAX as i64);
    assert_eq!(assist_of(1134410003), 11344100);
  }
}
