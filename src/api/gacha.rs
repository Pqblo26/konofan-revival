use anyhow::Context;
use jwt_simple::prelude::Serialize;
use rand::seq::IteratorRandom;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use crate::user::grant::{grant_member, TUTORIAL_GACHA_MEMBERS};
use std::sync::Arc;
use tracing::{debug, info, warn};

use crate::api::master_all::get_master_manager;
use crate::api::{NotificationData, RemoteDataItemType};
use crate::blob::IntoRemoteData;
use crate::call::{CallCustom, CallResponse};
use crate::extractor::Params;
use crate::handler::{IntoHandlerResponse, Unsigned};
use crate::item::UpdateItemCountBy;
use crate::member::MemberPrototype;
use crate::user::session::Session;
use crate::{AppState, master};

// See [Wonder_Api_GachaInfoResponseDto_Fields]
#[derive(Default, Debug, Serialize)]
pub struct GachaInfo {
  pub gacha: Vec<GachaItem>,
}

impl CallCustom for GachaInfo {}

// See [Wonder_Api_GachainfoGachaResponseDto_Fields]
#[derive(Debug, Clone, Serialize)]
pub struct GachaItem {
  #[serde(rename = "gachaid")]
  pub gacha_id: i32,
  #[serde(with = "crate::bool_as_int")]
  pub daily: bool,
  pub type1: String,
  pub val1: i32,
  pub type10: String,
  pub val10: i32,
  pub ticket: i32,
  pub ticket_num: i32,
  pub draw_count: i32,
  pub remain_draw_count: i32,
  pub upperlimitcount: i32,
  pub user_story_id: i32,
  pub stepup_bonus: Option<StepupBonus>,
  pub random_bonus: Option<RandomBonus>,
  pub stepup_info: Option<StepupInfo>,
  pub select_info: Option<SelectInfo>,
  pub continuation_info: Option<ContinuationInfo>,
  pub member_select_info: Option<MemberSelectInfo>,
  pub first_free_ids: Vec<i32>,
}

// See [Wonder_Api_GachainfoStepupBonusResponseDto_Fields]
#[derive(Debug, Clone, Serialize)]
pub struct StepupBonus {
  pub gacha_item_id: u32,
  pub stepup_bonus_id: u32,
  pub step: u32,
}

// See [Wonder_Api_GachainfoRandomBonusResponseDto_Fields]
#[derive(Debug, Clone, Serialize)]
pub struct RandomBonus {
  pub gacha_item_id: i32,
  pub items: Vec<RandomBonusItem>,
}

// See [Wonder_Api_GachainfoRandomBonusItemResponseDto_Fields]
#[derive(Debug, Clone, Serialize)]
pub struct RandomBonusItem {
  pub pack_id: i64,
  pub rate: i32,
}

// See [Wonder_Api_GachainfoStepupResponseDto_Fields]
#[derive(Debug, Clone, Serialize)]
pub struct StepupInfo {
  pub step: i32,
  #[serde(rename = "loop")]
  pub loop_count: i32,
  pub is_drawable: bool,
}

// See [Wonder_Api_GachainfoSelectResponseDto_Fields]
#[derive(Debug, Clone, Serialize)]
pub struct SelectInfo {
  pub select_character_id: i32,
  pub select_character_id_list: Vec<i32>,
}

// See [Wonder_Api_GachainfoContinuationResponseDto_Fields]
#[derive(Debug, Clone, Serialize)]
pub struct ContinuationInfo {
  pub remain_sns_share_count: i32,
  pub next_draw: bool,
}

// See [Wonder_Api_GachainfoMemberSelectResponseDto_Fields]
#[derive(Debug, Clone, Serialize)]
pub struct MemberSelectInfo {
  pub select_member_id_list: Vec<i64>,
}

impl GachaItem {
  pub fn new_simple(gacha_id: i32) -> Self {
    Self {
      gacha_id,
      daily: true,
      type1: String::new(),
      val1: 0,
      type10: String::new(),
      val10: 0,
      ticket: 0,
      ticket_num: 0,
      draw_count: 1,
      remain_draw_count: 0,
      upperlimitcount: 0,
      user_story_id: 0,
      stepup_bonus: None,
      random_bonus: None,
      stepup_info: None,
      select_info: None,
      continuation_info: None,
      member_select_info: None,
      first_free_ids: vec![],
    }
  }
}

// See [Wonder_Api_GachaTutorialResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct GachaTutorial {
  pub gacha_id: i32,
  pub goods: Vec<GachaGoodItem>,
}

impl CallCustom for GachaTutorial {}

// See [Wonder_Api_GachaTutorialGoodsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct GachaGoodItem {
  pub item_type: i32,
  pub item_id: i64,
  pub item_num: i32,
  #[serde(with = "crate::bool_as_int")]
  pub is_new: bool,
}

impl GachaGoodItem {
  pub fn new(item_type: i32, item_id: i64, item_num: i32, is_new: bool) -> Self {
    Self {
      item_type,
      item_id,
      item_num,
      is_new,
    }
  }
}

// See [Wonder_Api_GachanormalResponseDto_Fields]
// See [Wonder_Api_GachachainResponseDto_Fields]
// See [Wonder_Api_GachadailyResponseDto_Fields]
#[derive(Default, Debug, Serialize)]
pub struct GachaResult {
  pub gacha_id: i32,
  pub goods: Vec<GachaGood>,
  pub bonus_info: Option<BonusInfo>,
  pub bonus_step: Option<StepupBonusStep>,
}

impl CallCustom for GachaResult {}

// See [Wonder_Api_GachaStepupBonusStepResponseDto_Fields]
#[derive(Default, Debug, Serialize)]
pub struct StepupBonusStep {
  pub stepup_bonus_id: i32,
  pub old_step: i32,
  pub new_step: i32,
}

// See [Wonder_Api_GachanormalGoodsResponseDto_Fields]
// See [Wonder_Api_GachachainGoodsResponseDto_Fields]
// See [Wonder_Api_GachadailyGoodsResponseDto_Fields]
#[derive(Default, Debug, Serialize)]
pub struct GachaGood {
  pub itemtype: i32,
  pub itemid: i64,
  pub itemnum: i32,
  #[serde(with = "crate::bool_as_int")]
  pub isnew: bool,
}

impl GachaGood {
  pub fn new(itemtype: i32, itemid: i64, itemnum: i32, isnew: bool) -> Self {
    Self {
      itemtype,
      itemid,
      itemnum,
      isnew,
    }
  }
}

// See [Wonder_Api_GachaBonusInfoResponseDto_Fields]
#[derive(Default, Debug, Serialize)]
pub struct BonusInfo {
  pub items: Vec<BonusItem>,
  pub rare: i32,
  pub bonus_type: i32,
  pub bonus_animation: String,
}

// See [Wonder_Api_GachaBonusItemResponseDto_Fields]
#[derive(Default, Debug, Serialize)]
pub struct BonusItem {
  pub item_type: i32,
  pub item_id: i64,
  pub item_num: i32,
}

/// One row of `gacha.banners`: which banners Recruit lists, in what order, and whether they
/// have the daily draw.
struct BannerRow {
  gacha_id: i64,
  enabled: bool,
  daily: bool,
}

/// Banners for Recruit. Without enabled rows in `gacha.banners`, every banner of the master is
/// listed (except the disabled ones); with some, only those, in their `sort_order`.
async fn listed_banners(client: &tokio_postgres::Client) -> anyhow::Result<Vec<GachaItem>> {
  #[rustfmt::skip]
  let rows = client.query(/* language=postgresql */ r#"
    select gacha_id, enabled, daily
    from gacha.banners
    where (start_at is null or start_at <= now()) and (end_at is null or end_at > now())
    order by sort_order, gacha_id
  "#, &[]).await;
  // Without the table (migration not applied yet) Recruit still lists every banner
  let rows = rows.unwrap_or_else(|error| {
    warn!(?error, "failed to load gacha.banners, listing every banner");
    Vec::new()
  });
  let rows = rows
    .iter()
    .map(|row| BannerRow {
      gacha_id: row.get("gacha_id"),
      enabled: row.get("enabled"),
      daily: row.get("daily"),
    })
    .collect::<Vec<_>>();

  let master_ids = get_master_manager()
    .get_master("gacha")
    .iter()
    .filter_map(|gacha| gacha["gacha_id"].as_str()?.parse::<i64>().ok())
    .collect::<Vec<_>>();
  let banner = |row: &BannerRow| GachaItem {
    daily: row.daily,
    ..GachaItem::new_simple(row.gacha_id as i32)
  };

  let enabled = rows.iter().filter(|row| row.enabled).collect::<Vec<_>>();
  if !enabled.is_empty() {
    return Ok(
      enabled
        .into_iter()
        .filter(|row| {
          let known = master_ids.contains(&row.gacha_id);
          if !known {
            warn!(gacha_id = row.gacha_id, "gacha banner not in the master, not listed");
          }
          known
        })
        .map(banner)
        .collect(),
    );
  }
  Ok(
    master_ids
      .into_iter()
      .filter_map(|gacha_id| match rows.iter().find(|row| row.gacha_id == gacha_id) {
        Some(row) if !row.enabled => None,
        Some(row) => Some(banner(row)),
        None => Some(GachaItem::new_simple(gacha_id as i32)),
      })
      .collect(),
  )
}

/// The "limited" button of a banner (`policy` LIMIT): its draw count and how many times it can be
/// pressed (`policy_x`). Banners with one never have other buttons in the master.
fn limit_button(gacha_id: i32) -> Option<(i64, i32)> {
  let id = gacha_id.to_string();
  let field = |row: &Value, key: &str| row[key].as_str().and_then(|value| value.parse::<i64>().ok()).unwrap_or(0);
  get_master_manager()
    .get_master("gacha_item")
    .iter()
    .find(|row| row["gacha_id"].as_str() == Some(id.as_str()) && row["policy"].as_str() == Some("LIMIT"))
    .map(|row| (field(row, "drawcount").max(1), field(row, "policy_x") as i32))
}

/// Buttons usable `policy_x` times that are not LIMIT (SELECT, MEMBER_SELECT, RESET): the client
/// takes a banner with `remain_draw_count` 0 as used up and drops it from Recruit, as happened
/// with 410436 (SELECT, once) although it had never been drawn.
fn counted_button(gacha_id: i32) -> Option<(i64, i32)> {
  let id = gacha_id.to_string();
  let field = |row: &Value, key: &str| row[key].as_str().and_then(|value| value.parse::<i64>().ok()).unwrap_or(0);
  get_master_manager()
    .get_master("gacha_item")
    .iter()
    .find(|row| {
      row["gacha_id"].as_str() == Some(id.as_str())
        && matches!(row["policy"].as_str(), Some("SELECT" | "MEMBER_SELECT" | "RESET"))
        && field(row, "policy_x") > 0
    })
    .map(|row| (field(row, "drawcount").max(1), field(row, "policy_x") as i32))
}

/// Presses left on a limited button: its `policy_x` minus the draws the player made on the
/// banner (one `gacha.user_draws` row per member drawn).
async fn limit_remaining(
  client: &tokio_postgres::Client,
  user_id: crate::user::id::UserId,
  gacha_id: i32,
  (draw_count, limit): (i64, i32),
) -> anyhow::Result<i32> {
  #[rustfmt::skip]
  let drawn: i64 = client.query_one(/* language=postgresql */ r#"
    select count(*) from gacha.user_draws where user_id = $1 and gacha_id = $2
  "#, &[&user_id, &(gacha_id as i64)]).await.context("failed to count gacha draws")?.get(0);
  Ok((limit - (drawn / draw_count) as i32).max(0))
}

/// Limited buttons: the client only enables a banner whose LIMIT button comes with `type1` or
/// `type10` "limit" (`GachainfoGachaResponseDto.LimitGachaEnable`, used by
/// `GachaScreen.IsGachaEnable`); without it, as Axel sent, those banners (545 buttons) never showed.
async fn set_limit(
  client: &tokio_postgres::Client,
  user_id: crate::user::id::UserId,
  banner: &mut GachaItem,
) -> anyhow::Result<()> {
  if let Some(button) = counted_button(banner.gacha_id) {
    banner.remain_draw_count = limit_remaining(client, user_id, banner.gacha_id, button).await?;
    banner.upperlimitcount = button.1;
  }
  let Some(button) = limit_button(banner.gacha_id) else { return Ok(()) };
  let remaining = limit_remaining(client, user_id, banner.gacha_id, button).await?;
  banner.remain_draw_count = remaining;
  banner.upperlimitcount = button.1;
  if remaining > 0 {
    if button.0 == 1 {
      banner.type1 = String::from("limit");
      banner.val1 = remaining;
    } else {
      banner.type10 = String::from("limit");
      banner.val10 = remaining;
    }
  }
  Ok(())
}

/// Policies that make the client list a banner only with a gacha notice (type 12, value = banner):
/// `GachaScreen.CreateGachaDataList` asks `HasNotification`, true for a banner with one of these
/// buttons, and then `ShouldShowGacha` hides it unless that notice came. Without it banner 410013
/// (LIMIT) was sent but never shown.
const NOTICE_POLICIES: &[&str] = &["RESET", "LIMIT", "SELECT", "ROULETTE", "ENCORE", "CONTINUATION", "MEMBER_SELECT", "STEP"];

fn needs_notice(gacha_id: i32) -> bool {
  let id = gacha_id.to_string();
  get_master_manager().get_master("gacha_item").iter().any(|row| {
    row["gacha_id"].as_str() == Some(id.as_str())
      && row["policy"].as_str().is_some_and(|policy| NOTICE_POLICIES.contains(&policy))
  })
}

pub async fn gacha_info(state: Arc<AppState>, session: Arc<Session>) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let mut banners = listed_banners(&client).await?;
  let mut notices = Vec::new();
  for banner in &mut banners {
    banner.random_bonus = crate::api::gacha_bonus::info_random_bonus(&**client, banner.gacha_id).await?;
    set_limit(&client, session.user_id, banner).await?;
    // A spent limited banner gets no notice, so it is hidden as in the original
    let spent = (limit_button(banner.gacha_id).is_some() || counted_button(banner.gacha_id).is_some())
      && banner.remain_draw_count <= 0;
    if needs_notice(banner.gacha_id) && !spent && banner.gacha_id != 323041 && banner.gacha_id != 410436 {
      notices.push(NotificationData { cmd: 1, kind: 12, key: 19, value: banner.gacha_id, msgkey: String::new(), tag: String::new() });
    }
  }
  info!(count = banners.len(), "gacha banners listed");
  let mut response: CallResponse<dyn CallCustom> = CallResponse::new_success(Box::new(GachaInfo { gacha: banners }));
  // response.time = Some(1723059410); // 7 Aug 2024
  // response.time = Some(1722718800); // 4 Aug 2024
  #[rustfmt::skip]
  response.add_notifications(vec![
    // also present 100001 and 500007
    // NotificationData { cmd: 1, kind: 12, key: 19, value: 200012, msgkey: String::new(), tag: String::new(), },
    // NotificationData { cmd: 1, kind: 12, key: 19, value: 410535, msgkey: String::new(), tag: String::new(), },
    NotificationData { cmd: 1, kind: 12, key: 19, value: 323041, msgkey: String::new(), tag: String::new(), }, // missing
    // NotificationData { cmd: 1, kind: 12, key: 19, value: 410553, msgkey: String::new(), tag: String::new(), },
    // NotificationData { cmd: 1, kind: 12, key: 19, value: 410123, msgkey: String::new(), tag: String::new(), },
    NotificationData { cmd: 1, kind: 12, key: 19, value: 410436, msgkey: String::new(), tag: String::new(), }, // present
    // NotificationData { cmd: 1, kind: 12, key: 19, value: 410565, msgkey: String::new(), tag: String::new(), },
    // NotificationData { cmd: 1, kind: 12, key: 19, value: 410433, msgkey: String::new(), tag: String::new(), }, // present
    // NotificationData { cmd: 1, kind: 12, key: 19, value: 410564, msgkey: String::new(), tag: String::new(), },
    // NotificationData { cmd: 1, kind: 12, key: 19, value: 410554, msgkey: String::new(), tag: String::new(), },
    // NotificationData { cmd: 1, kind: 12, key: 19, value: 410554, msgkey: String::new(), tag: String::new(), },
    // NotificationData { cmd: 1, kind: 12, key: 19, value: 410554, msgkey: String::new(), tag: String::new(), },
    // NotificationData { cmd: 1, kind: 12, key: 19, value: 410554, msgkey: String::new(), tag: String::new(), },
    // NotificationData { cmd: 1, kind: 12, key: 19, value: 410554, msgkey: String::new(), tag: String::new(), },
    // NotificationData { cmd: 1, kind: 26, key: 200012, value: 1, msgkey: String::new(), tag: String::new(), },
    // NotificationData { cmd: 1, kind: 26, key: 323083, value: 1, msgkey: String::new(), tag: String::new(), },
    // NotificationData { cmd: 1, kind: 26, key: 410436, value: 1, msgkey: String::new(), tag: String::new(), }, // present ref
    NotificationData { cmd: 1, kind: 26, key: 323041, value: 1, msgkey: String::new(), tag: String::new(), }, // missing ref
    // NotificationData { cmd: 1, kind: 26, key: 410554, value: 1, msgkey: String::new(), tag: String::new(), },
    // NotificationData { cmd: 1, kind: 27, key: 410535, value: 0, msgkey: String::new(), tag: String::new(), },
    // NotificationData { cmd: 1, kind: 27, key: 410554, value: 0, msgkey: String::new(), tag: String::new(), },
  ]);
  response.add_notifications(notices);
  Ok(Unsigned(response))
}

#[derive(Debug, Deserialize)]
pub struct GachaTutorialRequest {
  #[serde(rename = "type")]
  pub kind: i32,
}

pub async fn gacha_tutorial(Params(params): Params<GachaTutorialRequest>) -> impl IntoHandlerResponse {
  if params.kind == 1 {
    Unsigned(GachaTutorial {
      gacha_id: 100002,
      goods: vec![
        // Commented out for testing purposes because animations are slow
        GachaGoodItem::new(4, 1032102, 1, true),
        // GachaGoodItem::new(4, 1692100, 1, true),
        // GachaGoodItem::new(4, 1182100, 1, true),
        // GachaGoodItem::new(4, 1092100, 1, true),
        // GachaGoodItem::new(4, 1024126, 1, true),
        // GachaGoodItem::new(4, 1092100, 1, true),
        // GachaGoodItem::new(4, 1002100, 1, true),
        // GachaGoodItem::new(4, 1052102, 1, true),
        // GachaGoodItem::new(4, 1083100, 1, true),
        // GachaGoodItem::new(4, 1174130, 1, true),
      ],
    })
  } else {
    Unsigned(GachaTutorial {
      gacha_id: 100002,
      goods: vec![],
    })
  }
}

/// The tutorial gacha always gives the same 10 members (src/gacha-tutorial-reward.json). They are
/// stored once; the response is the captured one with the remote data for what was stored.
pub async fn gacha_tutorial_reward(state: Arc<AppState>, session: Arc<Session>) -> impl IntoHandlerResponse {
  let response = include_str!("../gacha-tutorial-reward.json");
  let mut response: Value = serde_json::from_str(response).unwrap();

  let mut client = state.get_database_client().await?;
  let transaction = client.transaction().await.context("failed to start transaction")?;
  #[rustfmt::skip]
  let already = transaction.query_one(/* language=postgresql */ r#"
    select exists(select 1 from user_members where user_id = $1 and member_id = $2)
  "#, &[&session.user_id, &TUTORIAL_GACHA_MEMBERS[0]]).await.context("failed to check tutorial members")?;
  let mut remote = Vec::new();
  if !already.get::<_, bool>(0) {
    for member_id in TUTORIAL_GACHA_MEMBERS {
      remote.extend(grant_member(&transaction, session.user_id, member_id).await?);
    }
  }
  transaction.commit().await.context("failed to commit transaction")?;
  info!(granted = !remote.is_empty(), "tutorial gacha reward");

  // Keep only the captured notifications (minus the mission badges, missions are not implemented)
  let object = response.as_object_mut().context("tutorial reward is not an object")?;
  object.remove("status");
  object.remove("time");
  object.remove("remotedata");
  if let Some(Value::Array(notifications)) = object.get_mut("notificationdata") {
    notifications.retain(|n| !(n["type"] == 7 && (n["key"] == 3 || n["key"] == 13)));
  }
  let mut response = CallResponse::new_success(Box::new(response));
  response.remote.extend(remote);
  Ok(Unsigned(response))
}

/// How a draw is paid.
#[derive(Debug, Clone, Copy)]
enum GachaPayment {
  /// Quartz button of `amount` draws (`money_type` 1 seen for the x10)
  Quartz,
  /// "Once daily" button (`policy` 1DAYLIMIT)
  Daily,
  /// Gacha ticket (`ticket_gacha`), one per press
  Ticket,
}

/// The `gacha_item` row of the button pressed.
fn gacha_button(gacha_id: i32, amount: usize, payment: GachaPayment) -> Option<&'static Value> {
  let id = gacha_id.to_string();
  let rows: Vec<&'static Value> = get_master_manager()
    .get_master("gacha_item")
    .iter()
    .filter(|row| row["gacha_id"].as_str() == Some(id.as_str()))
    .collect();
  let field = |row: &Value, key: &str| row[key].as_str().and_then(|value| value.parse::<i64>().ok()).unwrap_or(0);
  let daily = |row: &Value| row["policy"].as_str() == Some("1DAYLIMIT");
  match payment {
    GachaPayment::Daily => rows.iter().copied().find(|row| daily(row)),
    GachaPayment::Ticket => rows.iter().copied().find(|row| field(row, "ticket_gacha") != 0),
    GachaPayment::Quartz => rows
      .iter()
      .copied()
      .find(|row| !daily(row) && field(row, "drawcount") == amount as i64)
      .or_else(|| rows.iter().copied().find(|row| field(row, "drawcount") == amount as i64)),
  }
}

/// Takes the price of the button: quartz (free first when the button takes free quartz, else
/// paid only) or one gacha ticket. Returns None when there is not enough.
async fn pay_gacha(
  transaction: &deadpool_postgres::Transaction<'_>,
  user_id: crate::user::id::UserId,
  row: &Value,
  payment: GachaPayment,
) -> anyhow::Result<Option<Vec<crate::api::RemoteData>>> {
  let field = |key: &str| row[key].as_str().and_then(|value| value.parse::<i32>().ok()).unwrap_or(0);
  if let GachaPayment::Ticket = payment {
    let ticket_id = field("ticket_gacha") as i64;
    #[rustfmt::skip]
    let owned: i32 = transaction.query_opt(/* language=postgresql */ r#"
      select quantity from user_items where user_id = $1 and item_type = $2 and item_id = $3
    "#, &[&user_id, &(i32::from(RemoteDataItemType::Ticket) as i64), &ticket_id]).await
      .context("failed to read gacha tickets")?.map(|row| row.get(0)).unwrap_or(0);
    if owned < 1 {
      return Ok(None);
    }
    let update = UpdateItemCountBy::new(transaction).await?;
    let item = update.run(user_id, (RemoteDataItemType::Ticket, ticket_id), -1).await?;
    return Ok(Some(item.into_remote_data()));
  }

  let mut wallet = crate::user::wallet::Wallet::load(transaction, user_id).await?;
  let (free_price, paid_price) = (field("realmoneyfree"), field("realmoney"));
  let paid = if free_price > 0 {
    wallet.spend_quartz(free_price).is_ok()
  } else if paid_price > 0 {
    wallet.add(RemoteDataItemType::RealMoney, -(paid_price as i64)).is_ok()
  } else {
    true
  };
  if !paid {
    return Ok(None);
  }
  wallet.save(transaction, user_id).await?;
  Ok(Some(wallet.to_remote_data()))
}

async fn gacha_impl(
  state: Arc<AppState>,
  session: Arc<Session>,
  gacha_id: i32,
  payment: GachaPayment,
  amount: usize,
) -> impl IntoHandlerResponse {
  if is_assist_gacha(gacha_id) {
    return assist_gacha(state, session, gacha_id, amount).await;
  }
  let mut client = state.get_database_client().await.unwrap();
  let button = gacha_button(gacha_id, amount, payment);
  if button.is_none() {
    warn!(gacha_id, ?payment, amount, "no gacha_item row for this button, drawing for free");
  }

  if let Some(button) = limit_button(gacha_id) {
    if limit_remaining(&client, session.user_id, gacha_id, button).await.unwrap() <= 0 {
      warn!(gacha_id, ?payment, amount, "limited gacha button already used up");
      let response: CallResponse<dyn CallCustom> = CallResponse::new_custom(
        crate::call::STATUS_QUARTZ_NOT_ENOUGH,
        Box::new(GachaResult { gacha_id, goods: vec![], bonus_info: None, bonus_step: None }),
      );
      return Unsigned(response);
    }
  }

  let pool = load_draw_pool(&client, gacha_id).await.unwrap();
  let member_ids = if pool.is_empty() {
    warn!(
      ?gacha_id,
      "no rates in gacha.rates for this gacha, falling back to uniform random pool (import gacha_rates first)"
    );
    get_master_manager()
      .get_master("member")
      .iter()
      .filter(|member| member["rare"].as_str().unwrap().parse::<i32>().unwrap() >= 2)
      .choose_multiple(&mut rand::rng(), amount)
      .into_iter()
      .map(|member| member["id"].as_str().unwrap().parse::<i64>().unwrap())
      .collect::<Vec<_>>()
  } else {
    draw_from_pool(&pool, amount, &mut rand::rng())
  };
  info!(?gacha_id, ?member_ids, "gacha draw");

  let members = member_ids
    .into_iter()
    .map(MemberPrototype::load_from_id)
    .map(|prototype| prototype.create_member(prototype.id as i32))
    .collect::<Vec<_>>();

  let transaction = client.transaction().await.unwrap();

  let paid_remote = match button {
    Some(row) => match pay_gacha(&transaction, session.user_id, row, payment).await.unwrap() {
      Some(remote) => remote,
      None => {
        warn!(gacha_id, ?payment, amount, "not enough quartz or tickets for the gacha");
        let response: CallResponse<dyn CallCustom> = CallResponse::new_custom(
          crate::call::STATUS_QUARTZ_NOT_ENOUGH,
          Box::new(GachaResult { gacha_id, goods: vec![], bonus_info: None, bonus_step: None }),
        );
        return Unsigned(response);
      }
    },
    None => Vec::new(),
  };

  #[rustfmt::skip]
  let statement = transaction
    .prepare(/* language=postgresql */ r#"
      with new_member as (
        -- Insert into user_members, if not exists
        insert into user_members (user_id, member_id, xp, promotion_level)
          values ($1, $2, 0, 0)
          on conflict do nothing
          returning 1
      )
      -- Otherwise, insert into user_members_reserve
      insert into user_members_reserve (user_id, member_id)
      select $1, $2
      where not exists (select 1 from new_member);
    "#)
    .await
    .context("failed to prepare statement").unwrap();

  let character_piece_rate = get_master_manager()
    .get_master("gacha_character_piece_rate")
    .iter()
    .map(|item| {
      let rarity: i32 = item["rare"].as_str().unwrap().parse().unwrap();
      let rate: i32 = item["character_piece_rate"].as_str().unwrap().parse().unwrap();
      (rarity, rate)
    })
    .collect::<BTreeMap<_, _>>();
  let character_piece_mapping = get_master_manager()
    .get_master("character_piece")
    .iter()
    .map(|item| {
      let character_id: i64 = item["character_id"].as_str().unwrap().parse().unwrap();
      let piece_id: i64 = item["piece_id"].as_str().unwrap().parse().unwrap();
      (character_id, piece_id)
    })
    .collect::<BTreeMap<_, _>>();

  // Gift pack of the button ("set items"), see [crate::api::gacha_bonus]
  let (bonus_info, bonus_remote) =
    crate::api::gacha_bonus::give_bonus(&transaction, session.user_id, gacha_id, button).await.unwrap();

  let mut response: CallResponse<dyn CallCustom> = CallResponse::new_success(Box::new(GachaResult {
    gacha_id,
    goods: members
      .iter()
      .map(|member| GachaGood::new(RemoteDataItemType::Member.into(), member.id as i64, 1, true))
      .collect::<Vec<_>>(),
    bonus_info,
    bonus_step: None,
  }));

  let update = UpdateItemCountBy::new(&transaction).await.unwrap();
  for member in &members {
    let pieces = character_piece_rate.get(&member.prototype.rarity).copied().unwrap_or(0);
    if pieces > 0 {
      let piece_id = character_piece_mapping
        .get(&member.prototype.character_id)
        .copied()
        .unwrap();
      let item = update
        .run(session.user_id, (RemoteDataItemType::CharacterPiece, piece_id), pieces)
        .await
        .context("failed to execute query")
        .unwrap();
      info!(?item, character_id = ?member.prototype.character_id, "granted character pieces");
      response.add_remote_data(item.into_remote_data());
    }

    // Also adds the character (new accounts only have their starting characters) and skills
    response.add_remote_data(grant_member(&transaction, session.user_id, member.id as i64).await.unwrap());
  }

  #[rustfmt::skip]
  let log_statement = transaction
    .prepare(/* language=postgresql */ r#"
      insert into gacha.user_draws (user_id, gacha_id, item_type, item_id, item_num)
      values ($1, $2, $3, $4, 1)
    "#)
    .await
    .context("failed to prepare statement")
    .unwrap();
  let member_item_type: i32 = RemoteDataItemType::Member.into();
  for member in &members {
    transaction
      .execute(
        &log_statement,
        &[&session.user_id, &(gacha_id as i64), &member_item_type, &(member.id as i64)],
      )
      .await
      .context("failed to log gacha draw")
      .unwrap();
  }

  transaction.commit().await.unwrap();
  response.remote.extend(paid_remote);
  // After the payment: its wallet already includes the price
  response.remote.extend(bonus_remote);

  // Fixed very old bug back from commit [baa1fae0],
  // this was intended to be notification data and not remote data.
  // #[rustfmt::skip]
  // response.add_notifications(vec![
  //   NotificationData::new(1, 7, 2, 11, "".to_string(), "".to_string()),
  //   NotificationData::new(1, 7, 14, 1, "".to_string(), "".to_string()),
  //   NotificationData::new(1, 7, 14, 1, "".to_string(), "".to_string()),
  //   NotificationData::new(1, 7, 14, 1, "".to_string(), "".to_string()),
  //   NotificationData::new(1, 7, 3, 3, "".to_string(), "".to_string()),
  //   NotificationData::new(1, 7, 13, 7, "".to_string(), "".to_string()),
  //   NotificationData::new(1, 7, 34, 2, "show_button".to_string(), "".to_string()),
  //   NotificationData::new(1, 6, 1, 30030001, "".to_string(), "".to_string()),
  //   NotificationData::new(1, 10, 230731, 52307325, "".to_string(), "".to_string()),
  //   NotificationData::new(1, 10, 230831, 52308305, "".to_string(), "".to_string()),
  // ]);

  Unsigned(response)
}

#[derive(Debug, Deserialize)]
pub struct GachaChainRequest {
  pub gacha_id: i32,
  pub money_type: i32,
}

/// 10x pull
pub async fn gacha_chain(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<GachaChainRequest>,
) -> impl IntoHandlerResponse {
  info!(?params, "gachachain");
  gacha_impl(state, session, params.gacha_id, GachaPayment::Quartz, 10).await
}

#[derive(Debug, Deserialize)]
pub struct GachaNormalRequest {
  pub gacha_id: i32,
  pub money_type: i32,
}

/// 1x pull
pub async fn gacha_normal(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<GachaNormalRequest>,
) -> impl IntoHandlerResponse {
  info!(?params, "gachanormal");
  gacha_impl(state, session, params.gacha_id, GachaPayment::Quartz, 1).await
}

// See [Wonder_Api_GachadailyRequest_Fields]
#[derive(Debug, Deserialize)]
pub struct GachaDailyRequest {
  pub gacha_id: i32,
  pub money_type: i32,
}

pub async fn gacha_daily(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<GachaDailyRequest>,
) -> impl IntoHandlerResponse {
  info!(?params, "gachadaily");
  gacha_impl(state, session, params.gacha_id, GachaPayment::Daily, 1).await
}

/// Ticket recruits (e.g. the free 10x). The request has not been seen yet: its body is logged and
/// the gacha is taken from `gacha_id`; one ticket per press, `drawcount` draws.
pub async fn gacha_ticket(state: Arc<AppState>, session: Arc<Session>, request: crate::api::ApiRequest) -> impl IntoHandlerResponse {
  info!(body = ?request.body, "gachaticket request");
  let gacha_id: i32 = request.body.get("gacha_id").and_then(|value| value.parse().ok()).unwrap_or(0);
  let amount = gacha_button(gacha_id, 0, GachaPayment::Ticket)
    .and_then(|row| row["drawcount"].as_str()?.parse::<usize>().ok())
    .unwrap_or(1);
  gacha_impl(state, session, gacha_id, GachaPayment::Ticket, amount).await
}

#[derive(Debug, Deserialize)]
pub struct GachaRateRequest {
  pub gacha_id: i32,
}

#[derive(Debug, Deserialize)]
pub struct GachaRateAssistRequest {
  pub gacha_id: i32,
}

// See [Wonder_Api_GacharateAssistResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct GachaRateAssist {
  pub gacha_id: i32,
  pub rate: Vec<GachaRateRate>,
  pub limit_rate: Vec<GachaRateRate>,
  pub rare_rate: Vec<GachaRateRare>,
  pub limit_rare_rate: Vec<GachaRateRare>,
}

impl CallCustom for GachaRateAssist {}

/// Rates of an Assist Recruit, as for members: `gacha.rates` when it has rows for the banner,
/// otherwise the assumed rates of [assist_fallback_pool].
pub async fn gacha_rate_assist(
  state: Arc<AppState>,
  Params(params): Params<GachaRateAssistRequest>,
) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let pool = assist_draw_pool(&client, params.gacha_id).await?;
  let assists = crate::api::assist::assists();
  let rarity = |id: i64| assists.get(&id).map(|assist| assist.rare).unwrap_or(0);
  let to_rate = |probability: Decimal| (probability * Decimal::from(1000)).round().to_i32().unwrap_or(0);
  let rate_row = |id: i64, probability: Decimal| GachaRateRate {
    rarity: rarity(id),
    // Assist id: the client looks assists up in AssistMaster
    member_id: id,
    rate: to_rate(probability),
    is_rate_up: false,
    is_details_visible: rarity(id) >= 4,
    details_priority: 0,
  };
  let per_rarity = |rates: Vec<(i64, Decimal)>| {
    rates
      .into_iter()
      .fold(BTreeMap::new(), |mut acc, (id, probability)| {
        *acc.entry(rarity(id)).or_insert(Decimal::ZERO) += probability;
        acc
      })
      .into_iter()
      .rev()
      .map(|(rare, rate)| GachaRateRare { rare, rate: (rate * Decimal::from(100)).round().to_i32().unwrap_or(0) })
      .collect::<Vec<_>>()
  };
  let normal = pool.iter().map(|entry| (entry.member_id, entry.probability)).collect::<Vec<_>>();
  let pity = pool
    .iter()
    .filter_map(|entry| entry.probability_pity.map(|pity| (entry.member_id, pity)))
    .collect::<Vec<_>>();
  debug!(gacha_id = params.gacha_id, assists = pool.len(), "assist gacha rates");

  Ok(Unsigned(GachaRateAssist {
    gacha_id: params.gacha_id,
    rate: normal.iter().map(|&(id, probability)| rate_row(id, probability)).collect(),
    limit_rate: pity.iter().map(|&(id, probability)| rate_row(id, probability)).collect(),
    rare_rate: per_rarity(normal),
    limit_rare_rate: per_rarity(pity),
  }))
}

/// Assist Recruit banners: their buttons have `policy` ASSIST in `gacha_item` (500001-500008).
pub fn is_assist_gacha(gacha_id: i32) -> bool {
  let id = gacha_id.to_string();
  get_master_manager()
    .get_master("gacha_item")
    .iter()
    .any(|row| row["gacha_id"].as_str() == Some(id.as_str()) && row["policy"].as_str() == Some("ASSIST"))
}

/// Chance of each rarity in an Assist Recruit without rows in `gacha.rates`, in percent. The
/// official rates were not found anywhere: these are assumed (4★ like the member Recruit),
/// split evenly among the assists of that rarity.
const ASSIST_RARITY_RATES: [(i32, i64); 4] = [(4, 3_000), (3, 17_000), (2, 35_000), (1, 45_000)];

/// (year, month, day) of a master date such as "2023/4/10 0:00:00"; "0" or empty = None.
fn master_date(value: &str) -> Option<(i32, u32, u32)> {
  let mut parts = value.split(['/', ' ']);
  let year = parts.next()?.parse().ok()?;
  let month = parts.next()?.parse().ok()?;
  let day = parts.next()?.parse().ok()?;
  Some((year, month, day))
}

/// Draw pool of an Assist Recruit from the master: the Recruit assists (`type` 0) released by
/// the banner's start (collaboration assists, dated in the 2120s in the global master, are left
/// out), with [ASSIST_RARITY_RATES].
pub fn assist_fallback_pool(gacha_id: i32) -> Vec<DrawPoolEntry> {
  let id = gacha_id.to_string();
  let start = get_master_manager()
    .get_master("gacha")
    .iter()
    .find(|row| row["gacha_id"].as_str() == Some(id.as_str()))
    .and_then(|row| master_date(row["start_at"].as_str()?));
  let mut candidates = crate::api::assist::assists()
    .values()
    .filter(|assist| assist.kind == 0)
    .filter(|assist| match master_date(&assist.display_start) {
      Some(released) => released.0 < 2100 && start.is_none_or(|start| released <= start),
      None => false,
    })
    .collect::<Vec<_>>();
  candidates.sort_by_key(|assist| (std::cmp::Reverse(assist.rare), assist.id));

  let mut pool = Vec::new();
  for (rare, rate) in ASSIST_RARITY_RATES {
    let of_rarity = candidates.iter().filter(|assist| assist.rare == rare).collect::<Vec<_>>();
    if of_rarity.is_empty() {
      continue;
    }
    // Thousandths of a percent, rounded down: the weights only need to be proportional
    let each = Decimal::new(rate / of_rarity.len() as i64, 3);
    pool.extend(of_rarity.into_iter().map(|assist| DrawPoolEntry {
      member_id: assist.id,
      probability: each,
      probability_pity: None,
    }));
  }
  pool
}

/// `gacha.rates` rows of an Assist Recruit (item_id = assist id), or [assist_fallback_pool].
pub async fn assist_draw_pool(client: &tokio_postgres::Client, gacha_id: i32) -> anyhow::Result<Vec<DrawPoolEntry>> {
  let assists = crate::api::assist::assists();
  let pool = load_rates(client, gacha_id, |id| {
    assists.contains_key(&id) || assists.contains_key(&crate::api::assist::assist_of(id))
  })
  .await?
  .into_iter()
  .map(|mut entry| {
    if !assists.contains_key(&entry.member_id) {
      entry.member_id = crate::api::assist::assist_of(entry.member_id);
    }
    entry
  })
  .collect::<Vec<_>>();
  if !pool.is_empty() {
    return Ok(pool);
  }
  Ok(assist_fallback_pool(gacha_id))
}

/// Assist Recruit: pays Assist Recruit Tickets (one per draw, the ticket of the button), draws
/// assists and gives them (copies raise the level, past the maximum they become Assist Medals).
async fn assist_gacha(
  state: Arc<AppState>,
  session: Arc<Session>,
  gacha_id: i32,
  amount: usize,
) -> Unsigned<CallResponse<dyn CallCustom>> {
  match assist_gacha_impl(state, session, gacha_id, amount).await {
    Ok(response) => Unsigned(response),
    Err(error) => {
      tracing::error!(?error, gacha_id, amount, "assist gacha failed");
      Unsigned(CallResponse::new_custom(
        crate::call::STATUS_ERROR,
        Box::new(GachaAssistResult { gacha_id, goods: vec![] }),
      ))
    }
  }
}

async fn assist_gacha_impl(
  state: Arc<AppState>,
  session: Arc<Session>,
  gacha_id: i32,
  amount: usize,
) -> anyhow::Result<CallResponse<dyn CallCustom>> {
  let amount = amount.max(1);
  let mut client = state.get_database_client().await?;
  let pool = assist_draw_pool(&client, gacha_id).await?;
  let drawn = draw_from_pool(&pool, amount, &mut rand::rng());
  anyhow::ensure!(!drawn.is_empty(), "empty assist pool for gacha {gacha_id}");
  info!(gacha_id, ?drawn, "assist gacha draw");

  let ticket_id = gacha_button(gacha_id, amount, GachaPayment::Quartz)
    .or_else(|| gacha_button(gacha_id, 0, GachaPayment::Ticket))
    .and_then(|row| row["ticket_gacha"].as_str()?.parse::<i64>().ok())
    .filter(|&id| id != 0)
    .unwrap_or(1);
  let price = amount as i32;

  let transaction = client.transaction().await.context("failed to start transaction")?;
  let ticket_type = i32::from(RemoteDataItemType::AssistTicket) as i64;
  #[rustfmt::skip]
  let owned: i32 = transaction.query_opt(/* language=postgresql */ r#"
    select quantity from user_items where user_id = $1 and item_type = $2 and item_id = $3
  "#, &[&session.user_id, &ticket_type, &ticket_id]).await
    .context("failed to read assist tickets")?.map(|row| row.get(0)).unwrap_or(0);
  if owned < price {
    warn!(gacha_id, amount, owned, "not enough Assist Recruit Tickets");
    return Ok(CallResponse::new_custom(
      crate::call::STATUS_QUARTZ_NOT_ENOUGH,
      Box::new(GachaAssistResult { gacha_id, goods: vec![] }),
    ));
  }
  let update = UpdateItemCountBy::new(&transaction).await?;
  let paid = update
    .run(session.user_id, (RemoteDataItemType::AssistTicket, ticket_id), -price)
    .await?
    .into_remote_data();

  #[rustfmt::skip]
  let log_statement = transaction.prepare(/* language=postgresql */ r#"
    insert into gacha.user_draws (user_id, gacha_id, item_type, item_id, item_num)
    values ($1, $2, $3, $4, 1)
  "#).await.context("failed to prepare statement")?;
  let assist_type: i32 = RemoteDataItemType::Assist.into();
  let mut goods = Vec::new();
  let mut remote = Vec::new();
  let mut medals = 0;
  for assist_id in drawn {
    let (grant, granted) = crate::api::assist::grant_assist(&transaction, session.user_id, assist_id).await?;
    use crate::api::assist::AssistGrant;
    let is_new = matches!(grant, AssistGrant::New(_));
    if let AssistGrant::Medals(count) = grant {
      medals += count;
    }
    // The client looks the assist up in AssistMaster and works out the level itself
    goods.push(GachaAssistGood { item_type: assist_type, item_id: assist_id, item_num: 1, is_new });
    remote.extend(granted);
    transaction
      .execute(&log_statement, &[&session.user_id, &(gacha_id as i64), &assist_type, &assist_id])
      .await
      .context("failed to log assist draw")?;
  }
  transaction.commit().await.context("failed to commit transaction")?;
  info!(gacha_id, ?goods, medals, "assist gacha result");

  let mut response: CallResponse<dyn CallCustom> =
    CallResponse::new_success(Box::new(GachaAssistResult { gacha_id, goods }));
  response.remote.extend(remote);
  response.remote.extend(paid);
  Ok(response)
}

// See [Wonder_Api_GachaAssistResponseDto_Fields] and [Wonder_Api_GachaAssistChainResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct GachaAssistResult {
  pub gacha_id: i32,
  pub goods: Vec<GachaAssistGood>,
}

impl CallCustom for GachaAssistResult {}

// See [Wonder_Api_GachaAssistGoodsResponseDto_Fields]: unlike the member Recruit, with underscores
#[derive(Debug, Serialize)]
pub struct GachaAssistGood {
  pub item_type: i32,
  pub item_id: i64,
  pub item_num: i32,
  #[serde(with = "crate::bool_as_int")]
  pub is_new: bool,
}

#[derive(Debug, Deserialize)]
pub struct GachaAssistRequest {
  pub gacha_id: i32,
}

/// Assist Recruit "Use x1" (seen in the game: `gacha_assist` with `gacha_id`).
pub async fn gacha_assist(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<GachaAssistRequest>,
) -> impl IntoHandlerResponse {
  assist_gacha(state, session, params.gacha_id, 1).await
}

/// Assist Recruit "Use x10" (seen in the game: `gacha_assist_chain` with `gacha_id`).
pub async fn gacha_assist_chain(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<GachaAssistRequest>,
) -> impl IntoHandlerResponse {
  assist_gacha(state, session, params.gacha_id, 10).await
}

// See [Wonder_Api_GachaAssistLogResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct GachaAssistLog {
  pub goods: Vec<GachaLogItem>,
}

impl CallCustom for GachaAssistLog {}

// See [Wonder_Api_GachalogGoodsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct GachaLogItem {
  #[serde(rename = "itemtype")]
  pub item_type: i32,
  #[serde(rename = "itemid")]
  pub item_id: i64,
  #[serde(rename = "itemnum")]
  pub item_num: i32,
  pub time: String,
  #[serde(rename = "gachaid")]
  pub gacha_id: i32,
}

/// Assist Recruit history: the assist draws of `gacha.user_draws`.
pub async fn gacha_assist_log(state: Arc<AppState>, session: Arc<Session>) -> impl IntoHandlerResponse {
  draw_log(&state, &session, true).await
}

/// One member of the rates screen: a row of `gacha.rates`, or a member of the uniform pool used
/// when the banner has no rates.
#[derive(Debug, Clone)]
pub struct RateEntry {
  pub member_id: i64,
  pub rarity: i32,
  /// Weight for normal draws (percent in the imported data; draws only use the proportions)
  pub probability: Decimal,
  /// Weight for the 10th draw of a 10x pull
  pub probability_pity: Option<Decimal>,
  pub is_rate_up: bool,
  pub details_priority: Option<i32>,
}

/// Rounds the shares of `weights` to integers that add up to exactly `total` (largest
/// remainder), so the screen adds up to 100% even after Pablo edits `gacha.rates`.
fn apportion(weights: &[Decimal], total: i64) -> Vec<i32> {
  let sum: Decimal = weights.iter().copied().sum();
  if sum <= Decimal::ZERO {
    return vec![0; weights.len()];
  }
  let exact = weights
    .iter()
    .map(|weight| (*weight).max(Decimal::ZERO) * Decimal::from(total) / sum)
    .collect::<Vec<_>>();
  let mut result = exact.iter().map(|share| share.floor().to_i64().unwrap_or(0)).collect::<Vec<_>>();
  let left = (total - result.iter().sum::<i64>()).max(0) as usize;
  let mut order = (0..exact.len()).collect::<Vec<_>>();
  order.sort_by(|&a, &b| {
    (exact[b] - exact[b].floor())
      .cmp(&(exact[a] - exact[a].floor()))
      .then(a.cmp(&b))
  });
  for &index in order.iter().take(left) {
    result[index] += 1;
  }
  result.into_iter().map(|value| value as i32).collect()
}

/// Per-member list ("rate"/"limitrate", thousandths of a percent) and per-rarity list
/// ("rarerate"/"limitrarerate", hundredths of a percent, as upstream Axel sends them).
fn rate_lists(entries: &[(&RateEntry, Decimal)]) -> (Vec<GachaRateRate>, Vec<GachaRateRare>) {
  let weights = entries.iter().map(|(_, weight)| *weight).collect::<Vec<_>>();
  let members = entries
    .iter()
    .zip(apportion(&weights, 100_000))
    .map(|((entry, _), rate)| GachaRateRate {
      rarity: entry.rarity,
      member_id: entry.member_id,
      rate,
      is_rate_up: entry.is_rate_up,
      is_details_visible: entry.details_priority.is_some(),
      details_priority: entry.details_priority.unwrap_or(0),
    })
    .collect();

  let by_rarity = entries.iter().fold(BTreeMap::new(), |mut acc, (entry, weight)| {
    *acc.entry(entry.rarity).or_insert(Decimal::ZERO) += *weight;
    acc
  });
  let rarities = by_rarity.keys().copied().collect::<Vec<_>>();
  let rare_weights = by_rarity.values().copied().collect::<Vec<_>>();
  let rares = rarities
    .into_iter()
    .zip(apportion(&rare_weights, 10_000))
    .rev()
    .map(|(rare, rate)| GachaRateRare { rare, rate })
    .collect();
  (members, rares)
}

/// The rates screen for the pool the draws use (see [gacha_impl]): each member's real chance,
/// which is its weight over the pool's total, and the 10th-draw table when the banner has one.
pub fn build_gacha_rate(gacha_id: i32, entries: &[RateEntry]) -> GachaRate {
  let mut sorted = entries.iter().collect::<Vec<_>>();
  sorted.sort_by_key(|entry| (std::cmp::Reverse(entry.rarity), entry.details_priority.is_none(), entry.member_id));

  let normal = sorted.iter().map(|entry| (*entry, entry.probability)).collect::<Vec<_>>();
  let pity = sorted
    .iter()
    .filter_map(|entry| entry.probability_pity.map(|pity| (*entry, pity)))
    .collect::<Vec<_>>();
  let (rate, rarerate) = rate_lists(&normal);
  // Without a 10th-draw table the 10th draw uses the normal one, and the screen leaves it out
  let (limitrate, limitrarerate) = if pity.iter().any(|(_, weight)| *weight > Decimal::ZERO) {
    rate_lists(&pity)
  } else {
    (vec![], vec![])
  };

  GachaRate {
    gacha_id,
    rate,
    limitrate,
    rarerate,
    limitrarerate,
    // Filled by [gacha_rate] from `gacha.bonus_rates` (see [crate::api::gacha_bonus::rates_screen])
    bonus_per_draw_count: 10,
    bonusrate: vec![],
  }
}

/// The members of the banner as the draws see them: `gacha.rates` (skipping unknown members),
/// or every member of 2★ and up with the same weight when the banner has no rates.
async fn load_rate_entries(client: &tokio_postgres::Client, gacha_id: i32) -> anyhow::Result<Vec<RateEntry>> {
  let rarities = get_master_manager()
    .get_master("member")
    .iter()
    .filter_map(|member| {
      Some((
        member["id"].as_str()?.parse::<i64>().ok()?,
        member["rare"].as_str()?.parse::<i32>().ok()?,
      ))
    })
    .collect::<std::collections::HashMap<_, _>>();

  #[rustfmt::skip]
  let rows = client.query(/* language=postgresql */ r#"
    select item_id, probability, probability_pity, is_rate_up, details_priority
    from gacha.rates
    where gacha_id = $1
  "#, &[&(gacha_id as i64)]).await.context("failed to read gacha rates")?;
  let entries = rows
    .iter()
    .filter_map(|row| {
      let member_id: i64 = row.get("item_id");
      let Some(&rarity) = rarities.get(&member_id) else {
        warn!(gacha_id, member_id, "gacha rate references unknown member, skipping");
        return None;
      };
      Some(RateEntry {
        member_id,
        rarity,
        probability: row.get("probability"),
        probability_pity: row.get("probability_pity"),
        is_rate_up: row.get("is_rate_up"),
        details_priority: row.get("details_priority"),
      })
    })
    .collect::<Vec<_>>();
  if !entries.is_empty() {
    return Ok(entries);
  }

  warn!(gacha_id, "no rates in gacha.rates for this gacha, showing the uniform fallback pool");
  Ok(
    rarities
      .into_iter()
      .filter(|&(_, rarity)| rarity >= 2)
      .map(|(member_id, rarity)| RateEntry {
        member_id,
        rarity,
        probability: Decimal::ONE,
        probability_pity: None,
        is_rate_up: false,
        details_priority: None,
      })
      .collect(),
  )
}

// CLIENT BUG: Clicking "Details" and immediately pressing back causes hard lock.
pub async fn gacha_rate(state: Arc<AppState>, Params(params): Params<GachaRateRequest>) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let entries = load_rate_entries(&client, params.gacha_id).await?;
  let mut rates = build_gacha_rate(params.gacha_id, &entries);
  (rates.bonus_per_draw_count, rates.bonusrate) = crate::api::gacha_bonus::rates_screen(&**client, params.gacha_id).await?;
  debug!(
    gacha_id = params.gacha_id,
    members = rates.rate.len(),
    rarerate = ?rates.rarerate.iter().map(|rare| (rare.rare, rare.rate)).collect::<Vec<_>>(),
    "gacha rates"
  );

  let response: CallResponse<dyn CallCustom> = CallResponse::new_success(Box::new(rates));
  Ok(Unsigned(response))
}

// See [Wonder_Api_GacharateResponseDto_Fields]
#[derive(Default, Debug, Serialize)]
pub struct GachaRate {
  pub gacha_id: i32,
  /// "10x recruit (1st-9th use) and 1x recruit appearance rates"
  pub rate: Vec<GachaRateRate>,
  /// "10x recruit (10th use) appearance rates".
  pub limitrate: Vec<GachaRateRate>,
  /// "10x recruit (1st-9th use) and 1x recruit". Derived from [rate].
  pub rarerate: Vec<GachaRateRare>,
  /// "10x recruit (10th use)". Derived from [limitrate].
  pub limitrarerate: Vec<GachaRateRare>,
  pub bonus_per_draw_count: i32,
  /// "10x recruit (draw [bonus_per_draw_count]) set item appearance rates"
  pub bonusrate: Vec<GachaRateBonusItem>,
}

// See [Wonder_Api_GacharateRateResponseDto_Fields]
// See [Wonder_Api_GacharateLimitrateResponseDto_Fields]
#[derive(Default, Debug, Serialize)]
pub struct GachaRateRate {
  #[serde(rename = "rare")]
  pub rarity: i32,
  #[serde(rename = "itemid")]
  pub member_id: i64,
  /// Three decimal places, e.g. 10.500 = 10.500%
  pub rate: i32,
  /// Displays "appearance rates up" in UI
  #[serde(rename = "pickup", with = "crate::bool_as_int")]
  pub is_rate_up: bool,
  /// Displays character in "character details" tab
  #[serde(rename = "detailview", with = "crate::bool_as_int")]
  pub is_details_visible: bool,
  #[serde(rename = "detailpriority")]
  pub details_priority: i32,
}

pub struct Rate(pub i32);

// See [Wonder_Api_GacharateRarerateResponseDto_Fields]
// See [Wonder_Api_GacharateLimitrarerateResponseDto_Fields]
#[derive(Default, Debug, Serialize)]
pub struct GachaRateRare {
  pub rare: i32,
  /// Three decimal places, e.g. 12.234 = 123.450%
  pub rate: i32,
}

// See [Wonder_Api_GacharateBonusrateResponseDto_Fields]
#[derive(Default, Debug, Serialize)]
pub struct GachaRateBonusItem {
  pub pack_id: i64,
  /// Three decimal places, e.g. 12.345 = 12.345%
  pub rate: i32,
}

impl CallCustom for GachaRate {}

/// Draw history shown in the gacha menu (members; assists have [gacha_assist_log]).
pub async fn gacha_log(state: Arc<AppState>, session: Arc<Session>) -> impl IntoHandlerResponse {
  draw_log(&state, &session, false).await
}

/// The 100 most recent draws, of assists or of everything else.
async fn draw_log(state: &AppState, session: &Session, assists: bool) -> anyhow::Result<Unsigned<GachaAssistLog>> {
  let client = state.get_database_client().await?;
  let assist_type: i32 = RemoteDataItemType::Assist.into();
  #[rustfmt::skip]
  let statement = client
    .prepare(/* language=postgresql */ r#"
      select gacha_id, item_type, item_id, item_num,
             to_char(drawn_at at time zone 'UTC', 'YYYY-MM-DD HH24:MI:SS') as time
      from gacha.user_draws
      where user_id = $1 and (item_type = $2) = $3
      order by drawn_at desc, id desc
      limit 100
    "#)
    .await
    .context("failed to prepare statement")?;
  let rows = client
    .query(&statement, &[&session.user_id, &assist_type, &assists])
    .await
    .context("failed to execute query")?;

  let goods = rows
    .into_iter()
    .map(|row| GachaLogItem {
      item_type: row.get("item_type"),
      // Assists by assist id; the first draws (28/11) were logged with their assist_details id
      item_id: match (row.get::<_, i32>("item_type"), row.get::<_, i64>("item_id")) {
        (item_type, id) if item_type == assist_type && id >= 100_000_000 => crate::api::assist::assist_of(id),
        (_, id) => id,
      },
      item_num: row.get("item_num"),
      time: row.get("time"),
      gacha_id: row.get::<_, i64>("gacha_id") as i32,
    })
    .collect();

  Ok(Unsigned(GachaAssistLog { goods }))
}

/// One row of `gacha.rates`, reduced to what is needed to perform a draw.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawPoolEntry {
  pub member_id: i64,
  /// Probability for normal draws, in percent (e.g. `0.500` = 0.5%).
  pub probability: Decimal,
  /// Probability for the guaranteed 10th draw of a 10x pull ("limitrate" in the client), in percent.
  pub probability_pity: Option<Decimal>,
}

/// Loads the draw pool of a gacha from `gacha.rates`.
/// Rows whose `item_id` is not a member in master data are skipped, so a bad row cannot crash a pull.
pub async fn load_draw_pool(client: &tokio_postgres::Client, gacha_id: i32) -> anyhow::Result<Vec<DrawPoolEntry>> {
  let members = get_master_manager().get_master("member");
  let known_members = members
    .iter()
    .filter_map(|member| member["id"].as_str().and_then(|id| id.parse::<i64>().ok()))
    .collect::<std::collections::HashSet<_>>();
  load_rates(client, gacha_id, |id| known_members.contains(&id)).await
}

/// `gacha.rates` rows of a gacha whose `item_id` passes [known] (others are skipped with a
/// warning).
async fn load_rates(
  client: &tokio_postgres::Client,
  gacha_id: i32,
  known: impl Fn(i64) -> bool,
) -> anyhow::Result<Vec<DrawPoolEntry>> {
  #[rustfmt::skip]
  let statement = client
    .prepare(/* language=postgresql */ r#"
      select item_id, probability, probability_pity
      from gacha.rates
      where gacha_id = $1
    "#)
    .await
    .context("failed to prepare statement")?;
  let rows = client
    .query(&statement, &[&(gacha_id as i64)])
    .await
    .context("failed to execute query")?;

  Ok(
    rows
      .into_iter()
      .map(|row| DrawPoolEntry {
        member_id: row.get("item_id"),
        probability: row.get("probability"),
        probability_pity: row.get("probability_pity"),
      })
      .filter(|entry| {
        let is_known = known(entry.member_id);
        if !is_known {
          warn!(?gacha_id, item_id = entry.member_id, "gacha rate references unknown item, skipping");
        }
        is_known
      })
      .collect(),
  )
}

/// Draws `amount` members from the pool, weighted by their probabilities. Duplicates are allowed.
///
/// For a 10x pull, the 10th draw uses `probability_pity` (the guaranteed-rarity rates)
/// if the gacha defines any; otherwise every draw uses the normal rates.
pub fn draw_from_pool<R: rand::Rng + ?Sized>(pool: &[DrawPoolEntry], amount: usize, rng: &mut R) -> Vec<i64> {
  use rand::distr::Distribution;
  use rand::distr::weighted::WeightedIndex;

  // Probabilities have 3 decimal places, so per-mille-of-percent integers are exact.
  let to_weight = |probability: Decimal| (probability * Decimal::from(1000)).round().to_u32().unwrap_or(0);

  let normal = WeightedIndex::new(pool.iter().map(|entry| to_weight(entry.probability))).ok();
  let pity = WeightedIndex::new(
    pool
      .iter()
      .map(|entry| entry.probability_pity.map(to_weight).unwrap_or(0)),
  )
  .ok();

  (0..amount)
    .filter_map(|index| {
      let is_pity_draw = amount == 10 && index == 9;
      let distribution = if is_pity_draw {
        pity.as_ref().or(normal.as_ref())
      } else {
        normal.as_ref()
      };
      distribution.map(|distribution| pool[distribution.sample(rng)].member_id)
    })
    .collect()
}

#[cfg(test)]
mod draw_tests {
  use super::*;
  use rand::SeedableRng;
  use rand::rngs::StdRng;
  use std::str::FromStr;

  fn entry(member_id: i64, probability: &str, pity: Option<&str>) -> DrawPoolEntry {
    DrawPoolEntry {
      member_id,
      probability: Decimal::from_str(probability).unwrap(),
      probability_pity: pity.map(|p| Decimal::from_str(p).unwrap()),
    }
  }

  #[test]
  fn respects_probabilities() {
    // 5% "rare" vs 95% "common"
    let pool = vec![entry(1, "5.000", None), entry(2, "95.000", None)];
    let mut rng = StdRng::seed_from_u64(42);
    let draws = draw_from_pool(&pool, 100_000, &mut rng);
    let rare = draws.iter().filter(|&&id| id == 1).count() as f64 / draws.len() as f64;
    assert!((rare - 0.05).abs() < 0.005, "rare rate was {rare}");
  }

  #[test]
  fn tenth_draw_uses_pity_rates() {
    // Member 1 can only appear on the 10th draw, member 2 never on the 10th draw.
    let pool = vec![entry(1, "0.000", Some("100.000")), entry(2, "100.000", None)];
    let mut rng = StdRng::seed_from_u64(7);
    for _ in 0..100 {
      let draws = draw_from_pool(&pool, 10, &mut rng);
      assert_eq!(draws.len(), 10);
      assert!(draws[..9].iter().all(|&id| id == 2));
      assert_eq!(draws[9], 1);
    }
  }

  #[test]
  fn without_pity_rates_tenth_draw_uses_normal_rates() {
    let pool = vec![entry(2, "100.000", None)];
    let mut rng = StdRng::seed_from_u64(1);
    assert_eq!(draw_from_pool(&pool, 10, &mut rng), vec![2; 10]);
  }

  #[test]
  fn empty_pool_draws_nothing() {
    let mut rng = StdRng::seed_from_u64(1);
    assert!(draw_from_pool(&[], 10, &mut rng).is_empty());
  }
}

#[cfg(test)]
mod rate_screen_tests {
  use super::*;
  use std::str::FromStr;

  fn entry(member_id: i64, rarity: i32, probability: &str, pity: Option<&str>) -> RateEntry {
    RateEntry {
      member_id,
      rarity,
      probability: Decimal::from_str(probability).unwrap(),
      probability_pity: pity.map(|p| Decimal::from_str(p).unwrap()),
      is_rate_up: false,
      details_priority: None,
    }
  }

  #[test]
  fn adds_up_to_100_percent() {
    // Three 4★ at 1% and 97 2★/3★ sharing the rest unevenly
    let mut entries = vec![
      entry(1, 4, "1.000", Some("33.334")),
      entry(2, 4, "1.000", Some("33.333")),
      entry(3, 4, "1.000", Some("33.333")),
    ];
    for id in 10..107 {
      let rarity = if id % 2 == 0 { 3 } else { 2 };
      entries.push(entry(id, rarity, "0.999", None));
    }
    let rates = build_gacha_rate(100001, &entries);
    assert_eq!(rates.rate.iter().map(|rate| rate.rate).sum::<i32>(), 100_000);
    assert_eq!(rates.rarerate.iter().map(|rare| rare.rate).sum::<i32>(), 10_000);
    assert_eq!(rates.rarerate[0].rare, 4, "highest rarity first");
    // Only the 4★ are in the 10th-draw table, and they share all of it
    assert_eq!(rates.limitrate.len(), 3);
    assert_eq!(rates.limitrate.iter().map(|rate| rate.rate).sum::<i32>(), 100_000);
    assert_eq!(rates.limitrarerate.len(), 1);
    assert_eq!((rates.limitrarerate[0].rare, rates.limitrarerate[0].rate), (4, 10_000));
  }

  #[test]
  fn shows_proportions_when_weights_do_not_add_up() {
    // Edited by hand: 2 and 6 are 25% and 75% of the draws
    let rates = build_gacha_rate(1, &[entry(1, 4, "2", None), entry(2, 3, "6", None)]);
    let by_member = rates.rate.iter().map(|rate| (rate.member_id, rate.rate)).collect::<Vec<_>>();
    assert_eq!(by_member, vec![(1, 25_000), (2, 75_000)]);
    assert!(rates.limitrate.is_empty() && rates.limitrarerate.is_empty());
  }

  #[test]
  fn apportion_is_exact() {
    let thirds = apportion(&[Decimal::ONE, Decimal::ONE, Decimal::ONE], 100);
    assert_eq!(thirds, vec![34, 33, 33]);
    assert_eq!(apportion(&[Decimal::ZERO, Decimal::ZERO], 100), vec![0, 0]);
  }
}
