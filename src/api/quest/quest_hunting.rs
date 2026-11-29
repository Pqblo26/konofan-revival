//! Hierarchy is Area (Relic Quest) -> Stage (Eris - Beginner)
//! Reference: https://youtu.be/S9fX6sbXRHw (also shows character upgrade and promotion)

use crate::api::battle_multi::{BattleCharacterLove, BattleClearReward, BattleMemberExp};
use crate::api::master_all::get_master_manager;
use crate::api::smith_upgrade::{DungeonAreaMaterialInfoResponseDto, FameQuestMaterialInfoResponseDto};
use crate::api::battle;
use crate::call::{CallCustom, CallResponse};
use crate::extractor::Params;
use crate::handler::{IntoHandlerResponse, Unsigned};
use crate::user::session::Session;
use crate::AppState;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use tracing::debug;
use crate::api::quest::progress::{
  area_daily_count, group_status, in_date_window, load_progress, open_today, quest_status, stage_unlocked,
  ProgressMap,
};
use crate::api::quest::stage::{stages_of_kind, StageKind};
use chrono::{DateTime, Utc};

// See [Wonder_Api_QuesthuntinglistResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct QuestHuntingListResponse {
  pub limitquests: Vec<HuntingLimitQuest>,
  pub freequests: Vec<HuntingFreeQuest>,
  /// Whether "purchase more attempts" button is enabled
  pub enablepackage: bool,
}

impl CallCustom for QuestHuntingListResponse {}

// See [Wonder_Api_QuesthuntinglistLimitquestsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct HuntingLimitQuest {
  pub area_id: i32,
  pub status: i32,
  /// Attempts left. "Challenges {master.limit_count - limit} / {master.limit_count}"
  pub limit: i32,
}

// See [Wonder_Api_QuesthuntinglistFreequestsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct HuntingFreeQuest {
  pub area_id: i32,
  pub status: i32,
}

fn row_int(row: &Value, key: &str) -> i32 {
  row[key].as_str().and_then(|v| v.parse().ok()).unwrap_or(0)
}

/// Free quest areas open now: permanent ones, the ones for today's day of the week, and none of
/// the old event areas (their dates are long past, and most only have Japanese names).
fn open_hunting_areas(now: DateTime<Utc>) -> Vec<&'static Value> {
  get_master_manager()
    .get_master("huntingquest_area")
    .iter()
    .filter(|area| {
      in_date_window(
        area["unlock_date_start"].as_str().unwrap_or("0"),
        area["unlock_date_end"].as_str().unwrap_or("0"),
        now,
      ) && open_today(area, now)
    })
    .collect()
}

/// Daily attempts of a free quest area, 0 = no limit.
pub fn hunting_area_limit(area_id: i32) -> i32 {
  get_master_manager()
    .get_master("huntingquest_area")
    .iter()
    .find(|area| row_int(area, "area_id") == area_id)
    .map(|area| row_int(area, "limit_count"))
    .unwrap_or(0)
}

fn hunting_area_status(progress: &ProgressMap, area_id: i32, now: DateTime<Utc>) -> i32 {
  group_status(
    stages_of_kind(StageKind::Hunting)
      .into_iter()
      .filter(|stage| stage.area_id == area_id)
      .map(|stage| {
        if stage_unlocked(stage, progress, now) {
          quest_status(progress.get(&stage.id))
        } else {
          0
        }
      }),
  )
}

pub async fn quest_hunting_list(state: Arc<AppState>, session: Arc<Session>) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let progress = load_progress(&client, session.user_id).await?;
  let now = Utc::now();
  let areas = open_hunting_areas(now);

  Ok(Unsigned(QuestHuntingListResponse {
    limitquests: areas
      .iter()
      .filter(|area| area["type"].as_str() == Some("LIMITED"))
      .map(|area| {
        let area_id = row_int(area, "area_id");
        let used = area_daily_count(&progress, StageKind::Hunting, area_id);
        HuntingLimitQuest {
          area_id,
          status: hunting_area_status(&progress, area_id, now),
          // The game shows "{limit_count - limit} / {limit_count}", so this is the attempts used
          limit: used.min(row_int(area, "limit_count")),
        }
      })
      .collect::<Vec<_>>(),
    freequests: areas
      .iter()
      .filter(|area| area["type"].as_str() == Some("FREE"))
      .map(|area| {
        let area_id = row_int(area, "area_id");
        HuntingFreeQuest {
          area_id,
          status: hunting_area_status(&progress, area_id, now),
        }
      })
      .collect::<Vec<_>>(),
    // Buying more attempts is not implemented
    enablepackage: false,
  }))
}

// See [Wonder_Api_QuesthuntingstagelistResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct QuestHuntingStageListResponse {
  pub quests: Vec<HuntingStageQuest>,
}

impl CallCustom for QuestHuntingStageListResponse {}

// Wonder.Util.ParameterUtil$$GetAttributeNum
// See [Wonder.Util.ParameterUtil$$GetAttributeNum]
// "all" = 8
// "wind" = 3
// "earth" = 2
// "water" = 1
// "0" = 7
// "thunder" = 4
// "light" = 5
// "cursed" = 6
// "fire" = 0
// "unattributed" = 7

// See [Wonder_Api_QuesthuntingstagelistQuestsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct HuntingStageQuest {
  pub stage_id: i32,
  /// 0 - unlocked (new), 1 - unlocked, 2 - completed, 3 - 100% completed
  pub status: i32,
  /// Unknown
  pub newstage: i32,
  pub task1: i32,
  pub task2: i32,
  pub task3: i32,
}

#[derive(Debug, Deserialize)]
pub struct QuestHuntingStageListRequest {
  pub area_id: i32,
}

pub async fn quest_hunting_stage_list(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<QuestHuntingStageListRequest>,
) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let progress = load_progress(&client, session.user_id).await?;
  let now = Utc::now();

  Ok(Unsigned(QuestHuntingStageListResponse {
    quests: stages_of_kind(StageKind::Hunting)
      .into_iter()
      .filter(|stage| stage.area_id == params.area_id && stage_unlocked(stage, &progress, now))
      .map(|stage| {
        let entry = progress.get(&stage.id);
        let tasks = entry.map(|entry| entry.tasks).unwrap_or_default();
        HuntingStageQuest {
          stage_id: stage.id,
          status: quest_status(entry),
          newstage: (entry.is_none()) as i32,
          task1: tasks[0] as i32,
          task2: tasks[1] as i32,
          task3: tasks[2] as i32,
        }
      })
      .collect::<Vec<_>>(),
  }))
}

#[derive(Debug, Serialize)]
pub struct QuestHuntingLimitStageListResponse {
  pub quests: Vec<HuntingLimitStageQuest>,
  pub bonuspack: i32,
}

impl CallCustom for QuestHuntingLimitStageListResponse {}

// See [Wonder_Api_QuestHuntingLimitStageListQuestsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct HuntingLimitStageQuest {
  pub stage_id: i32,
  pub challenge_count: i32,
}

pub async fn quest_hunting_limit_stage_list(state: Arc<AppState>, session: Arc<Session>) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let progress = load_progress(&client, session.user_id).await?;

  Ok(Unsigned(QuestHuntingLimitStageListResponse {
    quests: stages_of_kind(StageKind::Hunting)
      .into_iter()
      .map(|stage| HuntingLimitStageQuest {
        stage_id: stage.id,
        challenge_count: progress.get(&stage.id).map(|entry| entry.daily_count).unwrap_or(0),
      })
      .collect::<Vec<_>>(),
    bonuspack: 0,
  }))
}

#[derive(Debug, Deserialize)]
pub struct BattleHuntingStartRequest {
  pub quest_id: i32,
  #[serde(rename = "party_no")]
  pub party_id: i32,
}

pub async fn battle_hunting_start(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<BattleHuntingStartRequest>,
) -> impl IntoHandlerResponse {
  battle::make_battle_start(&state, &session, params.party_id, Some((params.quest_id, 1))).await
}

// See [Wonder_Api_BattlehuntingresultResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BattleHuntingResultResponse {
  pub limit: i32,
  pub exp: i32,
  pub lvup: i32,
  pub money: i32,
  pub storyunlock: Vec<i32>,
  /// Must contain all characters used in the battle
  pub love: Vec<BattleCharacterLove>,
  /// Must contain all members used in the battle
  pub member_exp: Vec<BattleMemberExp>,
  pub mission: Vec<i32>,
  pub reward: Vec<BattleReward>,
  pub clearreward: Vec<BattleClearReward>,
}

// See [Wonder_Api_FameQuestResultRewardResponseDto_Fields]
// See [Wonder_Api_BattlehuntingresultRewardResponseDto_Fields]
// See [Wonder_Api_ResultRewardResponseDto_Fields]
// See [Wonder_Api_MarathonSingleResultRewardResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BattleReward {
  pub itemtype: i32,
  pub itemid: i64,
  pub itemnum: i32,
  #[serde(with = "crate::bool_as_int")]
  pub is_rare: bool,
}

impl CallCustom for BattleHuntingResultResponse {}

// body={"party_no": "1", "win": "1", "quest_id": "416011", "memcheckcount": "0", "clearquestmission": "[12,13,15]", "wave": "3"}
#[derive(Debug, Deserialize)]
pub struct BattleHuntingResultRequest {
  #[serde(rename = "party_no")]
  pub party_id: i32,
  pub win: i32,
  pub quest_id: i32,
  pub memcheckcount: i32,
  pub clearquestmission: Vec<i32>,
  pub wave: i32,
}

pub async fn battle_hunting_result(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<BattleHuntingResultRequest>,
) -> impl IntoHandlerResponse {
  let outcome = crate::api::quest::finish::finish_quest_battle(
    &state,
    &session,
    params.quest_id,
    params.party_id,
    params.win != 0,
    &params.clearquestmission,
  )
  .await?;
  let mut response = CallResponse::new_success(Box::new(BattleHuntingResultResponse {
    limit: outcome.limit,
    exp: outcome.exp,
    lvup: outcome.lvup,
    money: outcome.money,
    storyunlock: vec![],
    love: outcome.love,
    member_exp: outcome.member_exp,
    mission: params.clearquestmission,
    reward: outcome.reward,
    clearreward: outcome.clearreward,
  }));
  response.remote.extend(outcome.remote);
  Ok(Unsigned(response))
}

#[derive(Debug, Serialize)]
pub struct HuntingQuestListByItemResponse {
  pub huntingquests: Vec<HuntingQuest>,
  pub eventboxgachas: Vec<i32>,
  pub exchanges: Vec<i32>,
  pub expedition: i32,
  pub scorechallenge: i32,
  pub scorechallenge_ex: i32,
  pub dungeon: DungeonAreaMaterialInfoResponseDto,
  pub fame_quest: Vec<FameQuestMaterialInfoResponseDto>,
}

// See [Wonder_Api_HuntingquestListByItemHuntingquestsResponseDto_Fields]
// See [Wonder_Api_BlacksmithquestlistHuntingquestsResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct HuntingQuest {
  pub quest_id: i32,
  pub task1: i32,
  pub task2: i32,
  pub task3: i32,
  pub limit: i32,
  pub status: i32,
}

impl CallCustom for HuntingQuestListByItemResponse {}

// body={"item_type": "16", "item_id": "161"}
#[derive(Debug, Deserialize)]
pub struct HuntingQuestListByItemRequest {
  pub item_type: i32,
  pub item_id: i64,
}

pub async fn hunting_quest_list_by_item(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<HuntingQuestListByItemRequest>,
) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let progress = load_progress(&client, session.user_id).await?;
  let now = Utc::now();
  let sources = crate::api::material_source::find(&progress, Some(params.item_type), params.item_id, now);
  let dungeon = crate::api::dungeon::material_progress(&client, session.user_id).await?;
  let other = crate::api::material_source::find_other(&progress, &dungeon, Some(params.item_type), params.item_id, now);
  debug!(?params, hunting = sources.hunting.len(), exchanges = ?sources.exchanges, ?other, "where to get item");

  Ok(Unsigned(HuntingQuestListByItemResponse {
    huntingquests: sources.hunting.iter().map(HuntingQuest::from).collect(),
    eventboxgachas: vec![],
    exchanges: sources.exchanges,
    expedition: other.expedition as i32,
    scorechallenge: other.scorechallenge as i32,
    scorechallenge_ex: other.scorechallenge_ex as i32,
    dungeon: DungeonAreaMaterialInfoResponseDto::from(&other),
    fame_quest: FameQuestMaterialInfoResponseDto::list(&other),
  }))
}

impl From<&crate::api::material_source::StageSource> for HuntingQuest {
  fn from(stage: &crate::api::material_source::StageSource) -> Self {
    HuntingQuest {
      quest_id: stage.quest_id,
      task1: stage.tasks[0],
      task2: stage.tasks[1],
      task3: stage.tasks[2],
      limit: stage.limit,
      status: stage.status,
    }
  }
}

// See [Wonder_Api_BattlehuntingskipRequest_Fields]
#[derive(Debug, Deserialize)]
pub struct BattleHuntingSkipRequest {
  pub skip: Vec<SkipInfoRequestDto>,
  pub splitcount: i32,
  pub max_splitcount: i32,
}

// See [Wonder_Api_SkipInfoRequestDto_Fields]
#[derive(Debug, Deserialize)]
pub struct SkipInfoRequestDto {
  pub quest_id: i32,
  pub skip_count: i32,
}

pub async fn battle_hunting_skip(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<BattleHuntingSkipRequest>,
) -> impl IntoHandlerResponse {
  Ok(Unsigned(crate::api::quest::skip::skip_quests(&state, &session, &params.skip).await?))
}
