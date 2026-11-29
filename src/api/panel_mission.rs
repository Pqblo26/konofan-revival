//! Panel missions (masters `mission_panel_group` and `mission_panel`): 102 panels of 9 missions.
//! Progress comes from what is already stored, like the Missions screen ([MissionState]), plus a
//! few things only panels ask for ([PanelData]). Received missions are kept in `user_missions`.
//! Reference: https://youtu.be/A47Qcj323C0
//! List of rules: jq '.[].rule' master/mission_panel.json -r | sort | uniq -c

use crate::api::master_all::get_master_manager;
use crate::api::mission_progress::{self, int, MissionState};
use crate::api::quest::stage::{stage_info, StageKind};
use crate::api::NotificationData;
use crate::call::{CallCustom, CallResponse};
use crate::extractor::Params;
use crate::handler::{IntoHandlerResponse, Signed};
use crate::user::grant::grant_items;
use crate::user::id::UserId;
use crate::user::session::Session;
use crate::user::wallet::Wallet;
use crate::AppState;
use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use tracing::info;

// See [Wonder_Api_PanelMissionListResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct PanelMissionListResponse {
  pub panel_missions: Vec<PanelMissionSummary>,
}

impl CallCustom for PanelMissionListResponse {}

// See [Wonder_Api_PanelMissionSummaryResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct PanelMissionSummary {
  pub panel_group_id: i32,
  pub achieved_mission_count: i32,
  pub receivable_mission_count: i32,
  pub is_challengeable: bool,
  pub is_new: bool,
}

/// Received bonus of a whole panel, kept in `user_missions` with the group id made negative (mission
/// ids are all positive).
fn bonus_id(panel_group_id: i32) -> i32 {
  -panel_group_id
}

/// Counter set once the player opens a panel (for its "NEW" mark).
fn seen_counter(panel_group_id: i32) -> String {
  format!("panel_seen_{panel_group_id}")
}

/// Panels whose banner (`panel_mission_small_banner_<id>`) is not in the client's asset catalog
/// (bundles 4.11.6): they showed as a pink box, so they are left out, and their dates are not
/// moved to now in `master_all` (the client hides panels out of their period).
pub const PANELS_WITHOUT_BANNER: &[i32] = &[20021, 21021, 21041, 21051, 21071];

/// `config/panels.toml`: which panels are open.
#[derive(Debug, Deserialize)]
struct PanelConfig {
  /// "eventos" (as in the original game, the panels of the active events' dates) or "todos"
  #[serde(default = "default_mode")]
  modo: String,
  /// Always open
  #[serde(default)]
  extra: Vec<i32>,
  /// Never open
  #[serde(default)]
  ocultar: Vec<i32>,
}

fn default_mode() -> String {
  "eventos".to_owned()
}

/// Dates of the masters as written in them ("2022/5/26 0:00:00", "2024/12/11 0:00"); "0" is none.
fn parse_master_date(value: &Value) -> Option<chrono::NaiveDateTime> {
  let text = value.as_str()?.trim();
  ["%Y/%m/%d %H:%M:%S", "%Y/%m/%d %H:%M"]
    .iter()
    .find_map(|format| chrono::NaiveDateTime::parse_from_str(text, format).ok())
}

/// Original (unpatched) rows of a master file: `master_all` moves the dates of the open panels
/// and of the active events to now, and the calendar needs the original ones.
fn original_master(name: &str) -> Vec<Value> {
  let path = std::path::Path::new("master").join(format!("{name}.json"));
  std::fs::read(&path)
    .ok()
    .and_then(|data| serde_json::from_slice::<Vec<Value>>(&data).ok())
    .unwrap_or_else(|| {
      tracing::warn!(?path, "failed to read master for the panel calendar");
      Vec::new()
    })
}

/// Panels open in the original game while one of these periods ran: the panel's period
/// (`start_at`..`end_at`, no end = permanent) overlaps the period. Panels dated 21xx were never
/// scheduled in the global version, so they never match.
pub fn panels_open_during(periods: &[(chrono::NaiveDateTime, chrono::NaiveDateTime)], groups: &[Value]) -> Vec<i32> {
  groups
    .iter()
    .filter(|group| {
      let Some(start) = parse_master_date(&group["start_at"]) else {
        return false;
      };
      let end = parse_master_date(&group["end_at"]).unwrap_or(chrono::NaiveDateTime::MAX);
      periods.iter().any(|(from, to)| start < *to && end > *from)
    })
    .map(|group| int(group, "panel_group_id"))
    .collect()
}

/// Panels shown to the player, decided once at startup like the active events. By default, the
/// ones the original game had while the events of `config/events.toml` ran (their own panels,
/// the panels of the same weeks and the permanent ones released before), so they go along with
/// the event calendar instead of all 97 at once.
pub fn open_panel_ids() -> &'static [i32] {
  static IDS: OnceLock<Vec<i32>> = OnceLock::new();
  IDS.get_or_init(|| {
    let config = config::Config::builder()
      .add_source(config::File::with_name("config/panels").required(false))
      .build()
      .and_then(|config| config.try_deserialize::<PanelConfig>())
      .unwrap_or_else(|error| {
        tracing::warn!("failed to load config/panels.toml, panels follow the events: {}", error);
        PanelConfig { modo: default_mode(), extra: vec![], ocultar: vec![] }
      });
    let groups = original_master("mission_panel_group");
    let mut ids = if config.modo == "todos" {
      groups.iter().map(|group| int(group, "panel_group_id")).collect()
    } else {
      let events = crate::api::master_all::active_event_ids();
      let periods = original_master("event_config")
        .iter()
        .filter(|event| event["event_id"].as_str().is_some_and(|id| events.iter().any(|active| active == id)))
        .filter_map(|event| Some((parse_master_date(&event["start_at"])?, parse_master_date(&event["end_at"])?)))
        .collect::<Vec<_>>();
      panels_open_during(&periods, &groups)
    };
    ids.extend(config.extra.iter().copied());
    ids.retain(|id| !config.ocultar.contains(id) && !PANELS_WITHOUT_BANNER.contains(id));
    ids.sort_unstable();
    ids.dedup();
    info!(mode = %config.modo, ?ids, "open panels");
    ids
  })
}

pub fn is_open_panel(panel_group_id: i32) -> bool {
  open_panel_ids().contains(&panel_group_id)
}

fn panel_groups() -> Vec<&'static Value> {
  get_master_manager()
    .get_master("mission_panel_group")
    .iter()
    .filter(|group| is_open_panel(int(group, "panel_group_id")))
    .collect()
}

fn panel_missions(panel_group_id: i32) -> Vec<&'static Value> {
  get_master_manager()
    .get_master("mission_panel")
    .iter()
    .filter(|mission| int(mission, "panel_group_id") == panel_group_id)
    .collect()
}

/// A panel can be played once the panel before it (enabled_id) is complete and, for the panels
/// of a character, once the player has that character (enabled_member_id).
fn is_challengeable(group: &Value, state: &MissionState) -> bool {
  let previous = int(group, "enabled_id");
  let member = int(group, "enabled_member_id") as i64;
  (previous == 0 || state.is_received_id(bonus_id(previous)))
    && (member == 0 || state.members.iter().any(|owned| owned.prototype.id == member))
}

/// (progress, target) of each mission of a panel; received missions always show as done.
fn mission_status(state: &MissionState, data: &PanelData, mission: &Value) -> (i32, i32, bool) {
  let target = panel_target(mission);
  let received = state.is_received_id(int(mission, "mission_id"));
  let progress = if received {
    target
  } else {
    panel_progress(state, data, mission).clamp(0, target)
  };
  (progress, target, received)
}

fn summaries(mission_state: &MissionState, data: &PanelData) -> Vec<PanelMissionSummary> {
  panel_groups()
    .iter()
    .map(|group| {
      let panel_group_id = int(group, "panel_group_id");
      let challengeable = is_challengeable(group, mission_state);
      let statuses = panel_missions(panel_group_id)
        .into_iter()
        .map(|mission| mission_status(mission_state, data, mission))
        .collect::<Vec<_>>();
      let achieved = statuses
        .iter()
        .filter(|(progress, target, _)| progress >= target)
        .count() as i32;
      let receivable = statuses
        .iter()
        .filter(|(progress, target, received)| progress >= target && !received)
        .count() as i32;
      PanelMissionSummary {
        panel_group_id,
        achieved_mission_count: achieved,
        receivable_mission_count: if challengeable { receivable } else { 0 },
        is_challengeable: challengeable,
        is_new: mission_state.counter_total(&seen_counter(panel_group_id)) == 0,
      }
    })
    .collect()
}

pub async fn panel_mission_list(state: Arc<AppState>, session: Arc<Session>) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let mission_state = MissionState::load(&client, session.user_id).await?;
  let data = PanelData::load(&client, session.user_id).await?;
  let panel_missions = summaries(&mission_state, &data);
  let mut response = CallResponse::new_success(Box::new(PanelMissionListResponse { panel_missions }));
  response.add_notifications(vec![badge(&mission_state, &data)]);
  Ok(Signed(response, session))
}

/// Badge 34 (type 7): the Home screen only shows its Panel Missions button when this badge says
/// "show_button" ("show_button_new" adds the NEW mark), and its counter is `value`. Seen in the
/// client (MyPageScreen.UpdatePanelMission) and in the original login data (value 2).
fn badge(mission_state: &MissionState, data: &PanelData) -> NotificationData {
  let receivable: i32 = summaries(mission_state, data).iter().map(|panel| panel.receivable_mission_count).sum();
  let any_seen = panel_groups()
    .iter()
    .any(|group| mission_state.counter_total(&seen_counter(int(group, "panel_group_id"))) > 0);
  let msgkey = if any_seen { "show_button" } else { "show_button_new" };
  NotificationData::new(1, 7, PANEL_BADGE_KEY, receivable, msgkey.to_owned(), String::new())
}

pub const PANEL_BADGE_KEY: i32 = 34;

/// The Panel Missions badge for login and Home.
pub async fn panel_badge(client: &deadpool_postgres::Client, user_id: UserId) -> anyhow::Result<NotificationData> {
  let mission_state = MissionState::load(client, user_id).await?;
  let data = PanelData::load(client, user_id).await?;
  Ok(badge(&mission_state, &data))
}

// See [Wonder_Api_PanelMissionRequest_Fields]
#[derive(Debug, Deserialize)]
pub struct PanelMissionRequest {
  pub panel_group_id: i32,
}

// See [Wonder_Api_PanelMissionResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct PanelMissionResponse {
  pub missions: Vec<PanelMissionDetail>,
  pub rewards: Vec<PanelMissionReward>,
  // "Bonus Acquired"
  pub complete_reward: PanelMissionCompleteReward,
}

impl CallCustom for PanelMissionResponse {}

// See [Wonder_Api_PanelMissionDetailResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct PanelMissionDetail {
  pub mission_id: i32,
  pub progress: i32,
  pub max_progress: i32,
  pub is_challengeable: bool,
}

// See [Wonder_Api_PanelMissionRewardResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct PanelMissionReward {
  pub mission_id: i32,
  #[serde(rename = "goodsid")]
  pub goods_id: Vec<MissionGood>,
  /// "You were unable to receive the following items, so they have been sent to your Gift Box."
  #[serde(rename = "unreceived_goodsid")]
  pub unreceived_goods_id: Vec<MissionGood>,
}

// See [Wonder_Api_PanelMissionCompleteRewardResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct PanelMissionCompleteReward {
  #[serde(rename = "goodsid")]
  pub goods_id: Vec<MissionGood>,
  #[serde(rename = "unreceived_goodsid")]
  pub unreceived_goods_id: Vec<MissionGood>,
}

// See [Wonder_Api_MissionGoodsidResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct MissionGood {
  pub item_type: i32,
  pub item_id: i64,
  pub item_num: i32,
}

fn goods(items: &[(i32, i64, i32)]) -> Vec<MissionGood> {
  items
    .iter()
    .map(|&(item_type, item_id, item_num)| MissionGood {
      item_type,
      item_id,
      item_num,
    })
    .collect()
}

fn pack_items(row: &Value) -> Vec<(i32, i64, i32)> {
  crate::api::exchange::get_pack(row["pack_id"].as_str().unwrap_or("0"))
    .map(crate::api::exchange::pack_contents)
    .unwrap_or_default()
}

/// Opening a panel: there is no "Accept" button, so the missions completed since the last visit
/// are received here (`rewards`), and the panel's bonus (`complete_reward`, "Bonus Acquired")
/// once all of its missions are received.
pub async fn panel_mission(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<PanelMissionRequest>,
) -> impl IntoHandlerResponse {
  let panel_group_id = params.panel_group_id;
  let mut client = state.get_database_client().await?;
  let mission_state = MissionState::load(&client, session.user_id).await?;
  let data = PanelData::load(&client, session.user_id).await?;
  let group = panel_groups()
    .into_iter()
    .find(|group| int(group, "panel_group_id") == panel_group_id);
  let challengeable = group.is_some_and(|group| is_challengeable(group, &mission_state));
  let missions = panel_missions(panel_group_id);

  let mut details = Vec::new();
  let mut rewards = Vec::new();
  let mut items = Vec::new();
  let mut received_ids = Vec::new();
  let mut all_received = !missions.is_empty();
  for mission in &missions {
    let mission_id = int(mission, "mission_id");
    let (progress, target, received) = mission_status(&mission_state, &data, mission);
    details.push(PanelMissionDetail {
      mission_id,
      progress,
      max_progress: target,
      is_challengeable: challengeable,
    });
    if !received && challengeable && progress >= target {
      let pack = pack_items(mission);
      rewards.push(PanelMissionReward {
        mission_id,
        goods_id: goods(&pack),
        unreceived_goods_id: vec![],
      });
      items.extend(pack);
      received_ids.push(mission_id);
    } else if !received {
      all_received = false;
    }
  }
  let mut complete_items = Vec::new();
  if let Some(group) = group.filter(|_| all_received && challengeable) {
    if !mission_state.is_received_id(bonus_id(panel_group_id)) {
      complete_items = pack_items(group);
      received_ids.push(bonus_id(panel_group_id));
    }
  }

  let transaction = client.transaction().await.context("failed to start transaction")?;
  let mut remote = Vec::new();
  if !received_ids.is_empty() {
    let mut wallet = Wallet::load(&transaction, session.user_id).await?;
    let all_items = items.iter().chain(complete_items.iter()).copied().collect::<Vec<_>>();
    remote = grant_items(&transaction, session.user_id, &mut wallet, &all_items).await?;
    #[rustfmt::skip]
    transaction.execute(/* language=postgresql */ r#"
      insert into user_missions (user_id, mission_id) select $1, unnest($2::int4[])
      on conflict (user_id, mission_id) do nothing
    "#, &[&session.user_id, &received_ids]).await.context("failed to save panel missions")?;
    wallet.save(&transaction, session.user_id).await?;
    remote.extend(wallet.to_remote_data());
  }
  #[rustfmt::skip]
  transaction.execute(/* language=postgresql */ r#"
    insert into user_mission_counters (user_id, counter, day, count) values ($1, $2, $3, 1)
    on conflict (user_id, counter, day) do nothing
  "#, &[&session.user_id, &seen_counter(panel_group_id), &crate::api::mission_progress::today()])
    .await
    .context("failed to mark panel as seen")?;
  transaction.commit().await.context("failed to commit transaction")?;
  if !received_ids.is_empty() {
    info!(panel_group_id, missions = ?received_ids, ?items, ?complete_items, "panel missions received");
  }

  let mut response = CallResponse::new_success(Box::new(PanelMissionResponse {
    missions: details,
    rewards,
    complete_reward: PanelMissionCompleteReward {
      goods_id: goods(&complete_items),
      unreceived_goods_id: vec![],
    },
  }));
  response.remote.extend(remote);
  // Counter of the Home button, now without what was just received
  let mission_state = MissionState::load(&client, session.user_id).await?;
  response.add_notifications(vec![badge(&mission_state, &data)]);
  Ok(Signed(response, session))
}

/// What the panel missions need besides [MissionState].
pub struct PanelData {
  /// Other players (the friend list shows every other account)
  friends: i32,
  /// Trial of the Ancients stages released
  enhance_released: i32,
  /// Member id -> sum of its five Fame ranks
  fame_ranks: HashMap<i64, i32>,
  fame_traits: i32,
  /// Item id -> quantity (materials)
  items: HashMap<i64, i32>,
  /// (rarity, level) of each weapon and accessory
  equipment: Vec<(i32, i32)>,
  /// Member id -> sum of the levels of its three skills
  skill_levels: HashMap<i64, i32>,
  /// Assist id -> level of the assists owned
  assists: HashMap<i64, i32>,
}

impl PanelData {
  pub async fn load(client: &deadpool_postgres::Client, user_id: UserId) -> anyhow::Result<Self> {
    let one = |row: &tokio_postgres::Row| row.get::<_, i32>(0);
    #[rustfmt::skip]
    let friends = one(&client.query_one(/* language=postgresql */ r#"
      select least(count(*), 99)::int from users where id != $1 and tutorial_progress = 99 and username is not null
    "#, &[&user_id]).await.context("failed to count friends")?);
    #[rustfmt::skip]
    let enhance_released = one(&client.query_one(/* language=postgresql */ r#"
      select count(*)::int from user_character_enhance where user_id = $1
    "#, &[&user_id]).await.context("failed to count released enhance stages")?);
    #[rustfmt::skip]
    let fame_ranks = client.query(/* language=postgresql */ r#"
      select member_id, (hp + attack + magicattack + defense + magicdefence)::int from user_member_fame where user_id = $1
    "#, &[&user_id]).await.context("failed to read fame ranks")?
      .iter().map(|row| (row.get(0), row.get(1))).collect();
    #[rustfmt::skip]
    let fame_traits = one(&client.query_one(/* language=postgresql */ r#"
      select count(*)::int from user_skill_pa_fame where user_id = $1
    "#, &[&user_id]).await.context("failed to count fame traits")?);
    let mut items = HashMap::new();
    #[rustfmt::skip]
    let rows = client.query(/* language=postgresql */ r#"
      select item_id, quantity from user_items where user_id = $1
    "#, &[&user_id]).await.context("failed to read items")?;
    for row in rows {
      let quantity: i32 = row.get(1);
      let entry = items.entry(row.get::<_, i64>(0)).or_insert(0);
      *entry = (*entry).max(quantity);
    }
    let rarities = equipment_rarities();
    #[rustfmt::skip]
    let equipment = client.query(/* language=postgresql */ r#"
      select item_id, level from user_items_equipment where user_id = $1
    "#, &[&user_id]).await.context("failed to read equipment")?
      .iter()
      .map(|row| (rarities.get(&row.get::<_, i64>(0)).copied().unwrap_or(0), row.get::<_, i32>(1)))
      .collect();
    // Skills without a row are still at level 1
    #[rustfmt::skip]
    let skill_levels = client.query(/* language=postgresql */ r#"
      select member_id, sum(level)::int + greatest(3 - count(*)::int, 0) from user_member_skills where user_id = $1
      group by member_id
    "#, &[&user_id]).await.context("failed to read member skills")?
      .iter().map(|row| (row.get(0), row.get(1))).collect();
    let assists = crate::api::assist::load_owned(client, user_id)
      .await?
      .into_iter()
      .map(|assist| (assist.assist_id, assist.level))
      .collect();
    Ok(PanelData {
      assists,
      friends,
      enhance_released,
      fame_ranks,
      fame_traits,
      items,
      equipment,
      skill_levels,
    })
  }
}

/// Weapon and accessory id -> rarity.
fn equipment_rarities() -> &'static HashMap<i64, i32> {
  static RARITIES: OnceLock<HashMap<i64, i32>> = OnceLock::new();
  RARITIES.get_or_init(|| {
    ["equip_weapon", "equip_accessory"]
      .iter()
      .flat_map(|master| get_master_manager().get_master(master).iter())
      .map(|row| (int(row, "id") as i64, int(row, "rare")))
      .collect()
  })
}

/// Stage ids of an event's quests and of its single boss.
fn event_stage_ids(master: &str, event_id: i32) -> Vec<i32> {
  let event_id = event_id.to_string();
  get_master_manager()
    .get_master(master)
    .iter()
    .filter(|stage| stage["event_id"].as_str() == Some(event_id.as_str()))
    .map(|stage| int(stage, "id"))
    .collect()
}

/// Events of a mission: rule_x is one event id or several joined by "_" ("24011_24012").
fn event_ids(mission: &Value) -> Vec<i32> {
  mission["rule_x"]
    .as_str()
    .unwrap_or("")
    .split('_')
    .filter_map(|id| id.parse().ok())
    .collect()
}

/// Fame Quest area id -> its rank.
fn fame_area_rank(area_id: i32) -> i32 {
  get_master_manager()
    .get_master("fame_quest_area")
    .iter()
    .find(|area| int(area, "id") == area_id)
    .map(|area| int(area, "quest_rank_id"))
    .unwrap_or(0)
}

/// What the client shows as the goal ("x/goal").
pub fn panel_target(mission: &Value) -> i32 {
  let (x, y, z) = (int(mission, "rule_x"), int(mission, "rule_y"), int(mission, "rule_z"));
  let target = match mission["rule"].as_str().unwrap_or("") {
    "panel_battle_chapter_normal" | "panel_battle_chapter_hard" => {
      mission_progress::target(&without_prefix(mission)).unwrap_or(1)
    }
    "panel_honor_change"
    | "panel_event_story_unique"
    | "panel_battle_fame_quest_rank"
    | "panel_collect_assist_unique" => 1,
    // (event, times)
    "panel_event_battle_count" | "panel_event_battle_boss_count" => y,
    // (event, times, character)
    "panel_event_battle_boss_count_character_unique"
    | "panel_event_battle_boss_count_sp_unique"
    | "panel_count_sp_damage" => y,
    // (hunting area, times, character)
    "panel_battle_count_hunt_unique_character_unique" => y,
    // (item, quantity), (rarity, times)
    "panel_collect_item" | "panel_create_count_weapon_or_accessories" => y,
    // (rank, rarity, how many)
    "panel_weapon_or_accessories_count_lvtraining" => z,
    // (member or assist, level)
    "panel_member_lv_unique"
    | "panel_count_member_limitlv_unique"
    | "panel_member_skilllv_unique"
    | "panel_member_fame_status_rank_unique"
    | "panel_assist_skilllv_unique" => y,
    _ => x,
  };
  target.max(1)
}

/// The same mission as a rule of the Missions screen ("panel_battle_chapter_normal" is
/// "battle_chapter_normal").
fn without_prefix(mission: &Value) -> Value {
  let mut mission = mission.clone();
  let rule = mission["rule"]
    .as_str()
    .unwrap_or("")
    .trim_start_matches("panel_")
    .to_owned();
  mission["rule"] = Value::String(rule);
  mission
}

/// Current value of a panel mission. Every count is since the account was made: the panels are
/// all open at once in local play, so "since the panel started" (PANEL_GROUP) is not kept apart.
pub fn panel_progress(state: &MissionState, data: &PanelData, mission: &Value) -> i32 {
  let (x, y) = (int(mission, "rule_x"), int(mission, "rule_y"));
  let clears = |ids: &[i32]| {
    ids
      .iter()
      .filter_map(|id| state.progress.get(id))
      .map(|progress| progress.clear_count)
      .sum::<i32>()
  };
  let stages_of = |kind: StageKind| {
    state.progress.iter().filter_map(move |(quest_id, progress)| {
      stage_info(*quest_id)
        .filter(|stage| stage.kind == kind)
        .map(|stage| (stage, progress))
    })
  };
  let member = |id: i32| state.members.iter().find(|member| member.prototype.id == id as i64);
  match mission["rule"].as_str().unwrap_or("") {
    "panel_battle_chapter_normal" | "panel_battle_chapter_hard" => state.progress(&without_prefix(mission)),
    "panel_player_login" => state.counter_total("login"),
    "panel_battle_count_expedition" => state.counter_total("expedition"),
    "panel_battle_count_score" => state.counter_total("score"),
    "panel_battle_count_score_ex" => state.counter_total("score_ex"),
    "panel_battle_count_score_or_score_ex" => state.counter_total("score") + state.counter_total("score_ex"),
    "panel_honor_change" => state.counter_total("honor"),
    "panel_greeting_count" => state.counter_total("greeting"),
    "panel_friend_count" => data.friends,
    "panel_enhance_count" => data.enhance_released,
    // Every story shows as read (story.rs)
    "panel_event_story_unique" => 1,
    "panel_event_battle_count" => event_ids(mission)
      .into_iter()
      .map(|event| {
        clears(&event_stage_ids("event_marathon_quest_stage", event))
          + clears(&event_stage_ids("event_quest_stage", event))
      })
      .sum(),
    "panel_event_battle_boss_count" => event_ids(mission)
      .into_iter()
      .map(|event| clears(&event_stage_ids("event_marathon_quest_stage_boss_single", event)))
      .sum(),
    "panel_member_total_friendlv" => state.affinity_levels.iter().sum(),
    "panel_collect_item" => data.items.get(&(x as i64)).copied().unwrap_or(0),
    "panel_create_count_weapon_or_accessories" => state.counter_total(&format!("craft_{x}")),
    "panel_weapon_or_accessories_count_lvtraining" => data
      .equipment
      .iter()
      .filter(|(rarity, level)| *rarity == y && *level >= x)
      .count() as i32,
    // The party is not checked: clears of the hunting area
    "panel_battle_count_hunt_unique_character_unique" => stages_of(StageKind::Hunting)
      .filter(|(stage, _)| stage.area_id == x)
      .map(|(_, progress)| progress.clear_count)
      .sum(),
    "panel_member_lv_unique" => member(x).map(|member| member.level()).unwrap_or(0),
    "panel_count_member_limitlv_unique" => member(x).map(|member| member.promotion_level).unwrap_or(0),
    "panel_member_skilllv_unique" => member(x)
      .map(|_| data.skill_levels.get(&(x as i64)).copied().unwrap_or(3))
      .unwrap_or(0),
    "panel_count_fame_add_status" => data.fame_ranks.values().sum(),
    "panel_member_fame_status_rank_unique" => data.fame_ranks.get(&(x as i64)).copied().unwrap_or(0),
    "panel_battle_count_fame_quest" => stages_of(StageKind::Fame)
      .map(|(_, progress)| progress.clear_count)
      .sum(),
    "panel_battle_fame_quest_rank" => stages_of(StageKind::Fame)
      .any(|(stage, progress)| progress.clear_count > 0 && fame_area_rank(stage.area_id) >= x)
      as i32,
    "panel_collect_count_skill_pa_fame" => data.fame_traits,
    "panel_collect_assist_unique" => data.assists.contains_key(&(x as i64)) as i32,
    "panel_assist_skilllv_unique" => data.assists.get(&(x as i64)).copied().unwrap_or(0),
    // Not kept: who was in the party or used a Super against a boss
    rule => {
      tracing::debug!(rule, "panel mission rule not counted");
      0
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn panels_of_the_new_year_event() {
    let groups = original_master("mission_panel_group");
    let date = |text: &str| parse_master_date(&Value::String(text.to_owned())).unwrap();
    // Event 24011 ran 2024/12/11 - 2024/12/23
    let open = panels_open_during(&[(date("2024/12/11 0:00"), date("2024/12/23 0:00"))], &groups);
    assert!(open.contains(&24011) && open.contains(&24012), "{open:?}");
    // Permanent panels released before it
    assert!(open.contains(&21031) && open.contains(&23114), "{open:?}");
    // Ended before, starts after, and never released in global (2123)
    assert!(!open.contains(&23121) && !open.contains(&24013) && !open.contains(&23051), "{open:?}");
    assert_eq!(open.len(), 10, "{open:?}");
  }
}
