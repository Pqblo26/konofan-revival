use crate::api::master_all::get_master_manager;
use crate::api::RemoteDataItemType;
use crate::blob::{AddEquipment, IntoRemoteData};
use crate::call::{CallCustom, CallResponse};
use crate::extractor::Params;
use crate::handler::{IntoHandlerResponse, Signed, Unsigned};
use crate::user::session::Session;
use crate::AppState;
use anyhow::Context;
use jwt_simple::prelude::Serialize;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use tracing::{debug, info, warn};

// See [Wonder_Api_BlacksmithlistResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BlacksmithList {
  pub items: Vec<BlacksmithlistItemsResponseDto>,
  pub equipped_weapon_list: Vec<BlacksmithEquippedItemResponseDto>,
  pub equipped_accessory_list: Vec<BlacksmithEquippedItemResponseDto>,
}

impl CallCustom for BlacksmithList {}

// See [Wonder_Api_BlacksmithlistItemsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BlacksmithlistItemsResponseDto {
  pub item_id: i64,
  pub item_type: i32,
  pub unlock: i32,
  pub newflag: i32,
}

// See [Wonder_Api_BlacksmithEquippedItemResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BlacksmithEquippedItemResponseDto {
  pub unique_id: i64,
  pub item_id: i64,
  pub use_party_num: i32,
  pub is_challenging_dungeon: bool,
}

/// Weapons and accessories in the user's parties, with how many parties use each, so the client
/// marks them and does not offer them as materials.
pub async fn equipped_lists(
  client: &deadpool_postgres::Client,
  user_id: crate::user::id::UserId,
) -> anyhow::Result<(Vec<BlacksmithEquippedItemResponseDto>, Vec<BlacksmithEquippedItemResponseDto>)> {
  #[rustfmt::skip]
  let rows = client.query(/* language=postgresql */ r#"
    select e.id, e.item_type, e.item_id, count(distinct f.party_id) as parties
    from user_items_equipment e
    join user_party_forms f on f.user_id = e.user_id and (f.weapon_id = e.id or f.accessory_id = e.id)
    where e.user_id = $1
    group by e.id, e.item_type, e.item_id
  "#, &[&user_id]).await.context("failed to read equipped items")?;
  let (mut weapons, mut accessories) = (Vec::new(), Vec::new());
  for row in rows {
    // Base id, as in the master (like itempoweruplist)
    let (id, item_type, item_id): (i64, i64, i64) = (row.get(0), row.get(1), row.get(2));
    let entry = BlacksmithEquippedItemResponseDto {
      unique_id: id,
      item_id,
      use_party_num: row.get::<_, i64>(3) as i32,
      is_challenging_dungeon: false,
    };
    if item_type == 6 {
      accessories.push(entry);
    } else {
      weapons.push(entry);
    }
  }
  Ok((weapons, accessories))
}

pub async fn blacksmith_list(state: Arc<AppState>, session: Arc<Session>) -> impl IntoHandlerResponse {
  let recipes = |master: &str, item_type: RemoteDataItemType| {
    get_master_manager()
      .get_master(master)
      .iter()
      .map(|item| BlacksmithlistItemsResponseDto {
        item_id: item["item_id"].as_str().unwrap().parse().unwrap(),
        item_type: item_type.into(),
        unlock: 1,
        newflag: 0,
      })
      .collect::<Vec<_>>()
  };
  let mut items = recipes("equip_weapon", RemoteDataItemType::Weapon);
  items.extend(recipes("equip_accessory", RemoteDataItemType::Accessory));

  let client = state.get_database_client().await?;
  let (equipped_weapon_list, equipped_accessory_list) = equipped_lists(&client, session.user_id).await?;

  Ok(Unsigned(BlacksmithList {
    items,
    equipped_weapon_list,
    equipped_accessory_list,
  }))
}

// See [Wonder_Api_BlacksmithResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BlacksmithResponse {
  pub items: Vec<BlacksmithItem>,
  pub returned_items: Vec<BlacksmithReturnedItem>,
}

impl CallCustom for BlacksmithResponse {}

// See [Wonder_Api_BlacksmithItemsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BlacksmithItem {
  pub unique_id: i64,
  pub item_type: i32,
  pub item_id: i64,
  pub item_num: i32,
}

// See [Wonder_Api_BlacksmithReturnedItemsResponseDto_Fields]
// See [Wonder_Api_ItempowerupReturnedItemsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BlacksmithReturnedItem {
  pub item_type: i32,
  pub item_id: i64,
  pub item_num: i32,
}

// body={"num": "1", "item_id": "12211", "material_equipments": "[]", "item_type": "5"}
// See [Wonder_Api_BlacksmithRequest_Fields]
#[derive(Debug, Deserialize)]
pub struct BlacksmithRequest {
  pub num: i32,
  pub item_type: i32,
  pub item_id: i64,
  /// Weapons or accessories used up as materials: [{unique_id, item_type}] (like item_power_up)
  pub material_equipments: Vec<crate::api::smith_upgrade::ItemPowerUpMaterial>,
}

pub async fn blacksmith(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<BlacksmithRequest>,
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

  // `num` equipments: pay their materials and money
  let num = params.num.clamp(1, 99);
  let (cost, money) = crate::api::smith_cost::craft_cost(params.item_type, params.item_id, num).context("unknown equipment")?;
  let mut wallet = crate::user::wallet::Wallet::load(&transaction, session.user_id).await?;
  let Some(mut paid) = crate::api::smith_cost::pay(&transaction, session.user_id, &mut wallet, &cost, money).await? else {
    warn!(?params, ?cost, money, "not enough to craft equipment");
    return Ok(Signed(CallResponse::new_success(Box::new(BlacksmithResponse { items: vec![], returned_items: vec![] })), session));
  };
  // Equipment used up as material
  let Some(used) =
    crate::api::smith_cost::use_material_equipment(&transaction, session.user_id, &params.material_equipments, &cost).await?
  else {
    warn!(?params, ?cost, "material equipment missing for crafting");
    return Ok(Signed(CallResponse::new_success(Box::new(BlacksmithResponse { items: vec![], returned_items: vec![] })), session));
  };
  paid.extend(used);
  wallet.save(&transaction, session.user_id).await?;
  // Only the Eris spent, as a delta (the whole wallet made the client show less, see item_power_up)
  if money > 0 {
    paid.push(crate::api::smith_cost::spend_money(money));
  }
  #[rustfmt::skip]
  let statement = transaction
    .prepare(/* language=postgresql */ r#"
      insert into user_items_equipment (user_id, item_type, item_id, level)
      values ($1, $2, $3, 0)
      returning id, item_type, item_id, level, is_locked
    "#)
    .await
    .context("failed to prepare statement")?;
  let mut items = Vec::new();
  let mut remote = Vec::new();
  for _ in 0..num {
    let row = transaction
      .query_one(&statement, &[&session.user_id, &(params.item_type as i64), &params.item_id])
      .await
      .context("failed to execute query")?;
    debug!(?row, "created equipment item");

    let id = row.get::<_, i64>("id");
    let item_type = row.get::<_, i64>("item_type") as i32;
    let item_id = row.get::<_, i64>("item_id");
    let level = row.get::<_, i32>("level");
    let is_locked = row.get::<_, bool>("is_locked");
    let item_details_id = crate::api::smith_cost::details(item_type, item_id, level)
      .and_then(|row| row["item_id_details"].as_str()?.parse::<i64>().ok())
      .or_else(|| item_to_item_details.get(&(item_id, level)).copied())
      .context(format!("missing item details for item_id={} level={}", item_id, level))?;
    items.push(BlacksmithItem {
      unique_id: id,
      item_type,
      item_id: item_details_id,
      item_num: 1,
    });
    remote.extend(
      AddEquipment::new(RemoteDataItemType::from(item_type), item_details_id, id as i32, is_locked).into_remote_data(),
    );
  }

  let mut response = CallResponse::new_success(Box::new(BlacksmithResponse {
    items,
    returned_items: vec![],
  }));
  response.remote.extend(remote);
  response.remote.extend(paid);

  transaction.commit().await.context("failed to commit transaction")?;
  info!(?params, ?cost, money, "crafted equipment");

  Ok(Signed(response, session))
}
