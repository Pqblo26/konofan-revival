use crate::api::master_all::get_master_manager;
use crate::api::quest::quest_fame::FameQuestReleaseConditionInfo;
use crate::api::quest::quest_hunting::HuntingQuest;
use crate::api::smith_craft::{BlacksmithEquippedItemResponseDto, BlacksmithItem, BlacksmithReturnedItem};
use crate::api::RemoteDataItemType;
use crate::blob::{AddEquipment, IntoRemoteData};
use crate::call::{CallCustom, CallResponse};
use crate::extractor::Params;
use crate::handler::{IntoHandlerResponse, Unsigned};
use crate::user::session::Session;
use crate::AppState;
use anyhow::Context;
use crate::user::wallet::Wallet;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tracing::{debug, info, warn};

// See [Wonder_Api_ItempoweruplistResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct PowerUpList {
  pub items: Vec<ItempoweruplistItemsResponseDto>,
  pub equipped_weapon_list: Vec<BlacksmithEquippedItemResponseDto>,
  pub equipped_accessory_list: Vec<BlacksmithEquippedItemResponseDto>,
}

impl CallCustom for PowerUpList {}

// See [Wonder_Api_ItempoweruplistItemsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ItempoweruplistItemsResponseDto {
  pub item_type: i32,
  pub item_id: i64,
  pub target_item_id: i32,
  pub lv: i32,
  #[serde(with = "crate::bool_as_int")]
  pub islock: bool,
  pub trial: bool,
}

pub async fn item_power_up_list(state: Arc<AppState>, session: Arc<Session>) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  #[rustfmt::skip]
  let statement = client
    .prepare(/* language=postgresql */ r#"
      select
        id,
        item_type,
        item_id,
        level,
        is_locked
      from user_items_equipment
      where user_id = $1
    "#)
    .await
    .context("failed to prepare statement")?;
  let items = client
    .query(&statement, &[&session.user_id])
    .await
    .context("failed to execute query")?;
  let (equipped_weapon_list, equipped_accessory_list) =
    crate::api::smith_craft::equipped_lists(&client, session.user_id).await?;

  Ok(Unsigned(PowerUpList {
    items: items
      .iter()
      .map(|item| ItempoweruplistItemsResponseDto {
        item_type: item.get::<_, i64>("item_type") as i32,
        item_id: item.get::<_, i64>("item_id"),
        target_item_id: item.get::<_, i64>("id") as i32,
        lv: item.get::<_, i32>("level"),
        islock: item.get::<_, bool>("is_locked"),
        trial: false,
      })
      .collect(),
    equipped_weapon_list,
    equipped_accessory_list,
  }))
}

// See [Wonder_Api_ItempowerupMaterialEquipmentsRequestDto_Fields]
#[derive(Debug, Deserialize)]
pub struct ItemPowerUpMaterial {
  pub unique_id: i32,
  pub item_type: i32,
}

// See [Wonder_Api_ItempowerupRequest_Fields]
#[derive(Debug, Deserialize)]
pub struct ItemPowerUpRequest {
  pub target_item_id: i64,
  pub item_type: i32,
  pub material_equipments: Vec<ItemPowerUpMaterial>,
  pub powerup_count: i32,
}

// See [Wonder_Api_ItempowerupItemsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ItemPowerUpItem {
  pub itemtype: i32,
  pub itemid: i32,
  pub itemnum: i32,
}

// See [Wonder_Api_ItempowerupResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ItemPowerUpResponse {
  pub items: Vec<ItemPowerUpItem>,
  pub returned_items: Vec<BlacksmithReturnedItem>,
}

impl CallCustom for ItemPowerUpResponse {}

pub async fn item_power_up(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<ItemPowerUpRequest>,
) -> impl IntoHandlerResponse {
  let equip_weapon_details = get_master_manager().get_master("equip_weapon_details");

  // (item_id, level) -> item_id_details
  let item_to_item_details: HashMap<(i64, i32), i64> = equip_weapon_details
    .iter()
    .map(|data| {
      let item_id: i64 = data["item_id"].as_str().unwrap().parse::<i64>().unwrap();
      let level: i32 = data["lv"].as_str().unwrap().parse::<i32>().unwrap();
      let item_id_details: i64 = data["item_id_details"].as_str().unwrap().parse::<i64>().unwrap();
      ((item_id, level), item_id_details)
    })
    .collect::<HashMap<_, _>>();

  let mut client = state.get_database_client().await?;
  let transaction = client.transaction().await.context("failed to start transaction")?;

  // Pay the materials and money of each level, and use up the equipment given as material
  #[rustfmt::skip]
  let current = transaction.query_one(/* language=postgresql */ r#"
    select item_id, level from user_items_equipment where id = $1 and user_id = $2
  "#, &[&params.target_item_id, &session.user_id]).await.context("equipment not found")?;
  let (current_item_id, current_level): (i64, i32) = (current.get(0), current.get(1));
  let Some((cost, money)) =
    crate::api::smith_cost::upgrade_cost(params.item_type, current_item_id, current_level, params.powerup_count)
  else {
    warn!(?params, current_level, "equipment can not be upgraded that far");
    return Ok(Unsigned(CallResponse::new_success(Box::new(ItemPowerUpResponse { items: vec![], returned_items: vec![] }))));
  };
  let mut wallet = Wallet::load(&transaction, session.user_id).await?;
  let Some(mut paid) = crate::api::smith_cost::pay(&transaction, session.user_id, &mut wallet, &cost, money).await? else {
    warn!(?params, ?cost, money, "not enough to upgrade equipment");
    return Ok(Unsigned(CallResponse::new_success(Box::new(ItemPowerUpResponse { items: vec![], returned_items: vec![] }))));
  };
  let Some(used) =
    crate::api::smith_cost::use_material_equipment(&transaction, session.user_id, &params.material_equipments, &cost).await?
  else {
    warn!(?params, ?cost, "material equipment missing for the upgrade");
    return Ok(Unsigned(CallResponse::new_success(Box::new(ItemPowerUpResponse { items: vec![], returned_items: vec![] }))));
  };
  paid.extend(used);
  wallet.save(&transaction, session.user_id).await?;
  // Only the Eris spent, as a delta: the client does not take it off by itself, and the whole
  // wallet on top made it show 50,000 less until the next login
  if money > 0 {
    paid.push(crate::api::smith_cost::spend_money(money));
  }
  #[rustfmt::skip]
  let statement = transaction
    .prepare(/* language=postgresql */ r#"
      update user_items_equipment
      set level = level + $4
      where id = $1 and user_id = $2 and item_type = $3
      returning id, item_type, item_id, level, is_locked
    "#)
    .await
    .context("failed to prepare statement")?;
  let row = transaction
    .query_one(
      &statement,
      &[&params.target_item_id, &session.user_id, &(params.item_type as i64), &params.powerup_count],
    )
    .await
    .context("failed to execute query")?;
  debug!(?row, "upgraded equipment item");

  let id = row.get::<_, i64>("id");
  let item_type = row.get::<_, i64>("item_type") as i32;
  let item_id = row.get::<_, i64>("item_id");
  let level = row.get::<_, i32>("level");
  let is_locked = row.get::<_, bool>("is_locked");
  let item_details_id = crate::api::smith_cost::details(item_type, item_id, level)
    .and_then(|row| row["item_id_details"].as_str()?.parse::<i64>().ok())
    .or_else(|| item_to_item_details.get(&(item_id, level)).copied())
    .context(format!("missing item details for item_id={} level={}", item_id, level))?;
  info!(?id, ?item_type, ?item_id, ?level, ?is_locked, ?cost, money, "upgraded item");

  let mut response = CallResponse::new_success(Box::new(ItemPowerUpResponse {
    items: vec![ItemPowerUpItem {
      itemtype: item_type,
      itemid: item_details_id as i32,
      itemnum: 1,
    }],
    returned_items: vec![],
  }));
  response.remote.extend(
    AddEquipment::new(
      RemoteDataItemType::from(item_type),
      item_details_id,
      id as i32,
      is_locked,
    )
    .into_remote_data(),
  );
  response.remote.extend(paid);

  transaction.commit().await.context("failed to commit transaction")?;

  Ok(Unsigned(response))
}

// See [Wonder_Api_BlacksmithquestlistResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BlacksmithQuestList {
  pub quests: Vec<BlacksmithQuest>,
  pub huntingquests: Vec<HuntingQuest>,
  pub eventquests: Vec<EventQuest>,
  pub eventboxgachas: Vec<i32>,
  pub exchanges: Vec<i32>,
  pub expedition: i32,
  pub scorechallenge: i32,
  pub scorechallenge_ex: i32,
  pub character_enhance: i32,
  pub dungeon: DungeonAreaMaterialInfoResponseDto,
  pub fame_quest: Vec<FameQuestMaterialInfoResponseDto>,
}

impl CallCustom for BlacksmithQuestList {}

// See [Wonder_Api_BlacksmithquestlistQuestsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BlacksmithQuest {
  pub quest_id: i32,
  pub task1: i32,
  pub task2: i32,
  pub task3: i32,
  pub limit: i32,
}

// See [Wonder_Api_BlacksmithquestlistEventquestsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct EventQuest {
  pub quest_id: i32,
  pub task1: i32,
  pub task2: i32,
  pub task3: i32,
  pub limit: i32,
  pub status: i32,
}

// See [Wonder_Api_DungeonAreaMaterialInfoResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct DungeonAreaMaterialInfoResponseDto {
  pub area_ids: Vec<i32>,
  pub unlocked_area_ids: Vec<i32>,
  pub challenging_area_id: i32,
}

// See [Wonder_Api_FameQuestMaterialInfoResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct FameQuestMaterialInfoResponseDto {
  pub stage_id: i32,
  pub is_challengeable: bool,
  pub release_condition: FameQuestReleaseConditionInfo,
  pub remaining_count: i32,
}

impl From<&crate::api::material_source::OtherSources> for DungeonAreaMaterialInfoResponseDto {
  fn from(other: &crate::api::material_source::OtherSources) -> Self {
    DungeonAreaMaterialInfoResponseDto {
      area_ids: other.dungeon_area_ids.clone(),
      unlocked_area_ids: other.dungeon_unlocked_area_ids.clone(),
      challenging_area_id: other.dungeon_challenging_area_id,
    }
  }
}

impl FameQuestMaterialInfoResponseDto {
  /// Same release conditions and daily count as the Fame Quest stage list (quest_fame.rs).
  pub fn list(other: &crate::api::material_source::OtherSources) -> Vec<Self> {
    other
      .fame
      .iter()
      .map(|stage| FameQuestMaterialInfoResponseDto {
        stage_id: stage.stage_id,
        is_challengeable: stage.is_challengeable,
        release_condition: FameQuestReleaseConditionInfo {
          key_quest: 2,
          story: 2,
          event_story: 2,
        },
        remaining_count: 1,
      })
      .collect()
  }
}

// body={"item_id": "12211"}
#[derive(Debug, Deserialize)]
pub struct BlacksmithQuestListRequest {
  pub item_id: i64,
}

pub async fn blacksmith_quest_list(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<BlacksmithQuestListRequest>,
) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let progress = crate::api::quest::progress::load_progress(&client, session.user_id).await?;
  let now = chrono::Utc::now();
  let sources = crate::api::material_source::find(&progress, None, params.item_id, now);
  let dungeon = crate::api::dungeon::material_progress(&client, session.user_id).await?;
  let other = crate::api::material_source::find_other(&progress, &dungeon, None, params.item_id, now);

  Ok(Unsigned(BlacksmithQuestList {
    quests: sources
      .main
      .iter()
      .map(|stage| BlacksmithQuest {
        quest_id: stage.quest_id,
        task1: stage.tasks[0],
        task2: stage.tasks[1],
        task3: stage.tasks[2],
        limit: stage.limit,
      })
      .collect(),
    huntingquests: sources.hunting.iter().map(HuntingQuest::from).collect(),
    eventquests: sources
      .event
      .iter()
      .map(|stage| EventQuest {
        quest_id: stage.quest_id,
        task1: stage.tasks[0],
        task2: stage.tasks[1],
        task3: stage.tasks[2],
        limit: stage.limit,
        status: stage.status,
      })
      .collect(),
    eventboxgachas: vec![],
    exchanges: sources.exchanges,
    expedition: other.expedition as i32,
    scorechallenge: other.scorechallenge as i32,
    scorechallenge_ex: other.scorechallenge_ex as i32,
    character_enhance: 0,
    dungeon: DungeonAreaMaterialInfoResponseDto::from(&other),
    fame_quest: FameQuestMaterialInfoResponseDto::list(&other),
  }))
}
