//! Reference: https://youtu.be/kbyEkBIw4-U

use crate::api::battle::{BattleMember, BattleParty, BattleStartResponse};
use crate::api::party_info::{Party, PartyForm, SpecialSkillInfo};
use crate::api::surprise::BasicBattlePartyForm;
use crate::api::{MemberFameStats, NotificationData, RemoteDataItemType};
use crate::call::{CallCustom, CallResponse};
use crate::extractor::Params;
use crate::handler::{IntoHandlerResponse, Unsigned};
use crate::member::{FetchUserMemberSkillsIn, FetchUserMembers, FetchUserMembersIn, FetchUserParty, Member, MemberActiveSkill, MemberPrototype, MemberStrength};
use crate::user::session::Session;
use crate::AppState;
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tracing::{info, warn};
use crate::api::exchange::{get_pack, pack_contents};
use crate::api::master_all::get_master_manager;
use crate::api::quest::progress::{load_progress, parse_master_date, record_quest};
use crate::blob::IntoRemoteData;
use crate::user::grant::grant_items;
use crate::user::id::UserId;
use crate::user::wallet::Wallet;
use crate::database::QueryExecutor;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::HashMap;

// See [Wonder_Api_ScorechallengeinfoResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ScoreChallengeInfoResponse {
  pub challengenum: i32,
  pub normalscore: i32,
  pub hardscore: i32,
  pub veryhardscore: i32,
  pub totalscore: i32,
  pub rank: i32,
  /// camelCase in the client (dump.cs): with snake_case it was missing and the Arena top said
  /// "Calculating Rankings"
  #[serde(rename = "inRankingPeriod")]
  pub in_ranking_period: i32,
  pub beforeinfo: Vec<ScoreChallengeinfoBeforeInfo>,
  pub best_score_info: Vec<ScoreChallengeMissionBestScoreInfo>,
}

impl CallCustom for ScoreChallengeInfoResponse {}

// See [Wonder_Api_ScorechallengeinfoBeforeinfoResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ScoreChallengeinfoBeforeInfo {
  pub scorechallengeid: i32,
  pub score: i32,
  pub rank: i32,
}

// See [Wonder_Api_ScorechallengeMissionBestScoreInfoResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ScoreChallengeMissionBestScoreInfo {
  pub elemental: String,
  pub scorechallenge_id: i32,
  pub best_score: i32,
  pub reward_type: i32,
}


// See [Wonder_Api_ScorechallengerankingResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ScoreChallengeRankingResponse {
  pub ranking: Vec<ScoreChallengeRanking>,
}

impl CallCustom for ScoreChallengeRankingResponse {}

// See [Wonder_Api_ScorechallengerankingRankingResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ScoreChallengeRanking {
  pub user_no: String,
  pub icon: i64,
  pub name: String,
  pub score: i32,
  pub rank: i32,
  pub scoremode: i32,
  pub honor_id: i64,
}

#[derive(Debug, Deserialize)]
pub struct ScoreChallengeRankingRequest {
  /// 1 - around me, 2 - global.
  pub mode: i32,
  /// Start after: 1, 1k, 5k, 10k, 20k, 30k (29951), 0 for around me.
  /// Can be an arbitrary number if "View next" or "View previous" is pressed.
  pub ranking: i32,
}


// See [Wonder_Api_ScorechallengebestscorepartyResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ScoreChallengeBestScorePartyResponse {
  pub user_name: String,
  pub icon: i64,
  pub rank: i32,
  pub bestscore: i32,
  /// Not displayed in-game.
  pub party_name: String,
  pub strength: i32,
  pub party: ScoreChallengeBestScoreParty,
  pub member: Vec<BestScorePartyMember>,
}

impl CallCustom for ScoreChallengeBestScorePartyResponse {}

// See [Wonder_Api_ScorechallengebestscorepartyMemberResponseDto_Fields]
// See [Wonder_Api_BasicBestScorePartyMemberResponseDto_Fields]
#[derive(Debug, Serialize, Deserialize)]
pub struct BestScorePartyMember {
  pub member_id: i64,
  pub lv: i32,
  pub ex_flg: i32,
}

// See [Wonder_Api_ScorechallengebestscorepartyPartyResponseDto_Fields]
#[derive(Debug, Serialize, Deserialize)]
pub struct ScoreChallengeBestScoreParty {
  pub party_forms: Vec<ScoreChallengeBestscorePartyFormInfoResponse>,
  pub assist: i32,
  pub sub_assists: Vec<i32>,
  pub party_passive_skill: ScoreChallengeBestscorePartyPassiveSkillInfoResponse,
}

// See [Wonder_Api_ScorechallengeBestscorePartyFormInfoResponseDto_Fields]
// See [Wonder_Api_BasicBestScorePartyFormInfoResponseDto_Fields]
/// Member IDs must be master IDs, not client-unique IDs, compared to other PartyForm structs.
#[derive(Debug, Serialize, Deserialize)]
pub struct ScoreChallengeBestscorePartyFormInfoResponse {
  pub form_no: i32,
  pub main: i32,
  pub sub1: i32,
  pub sub2: i32,
  pub weapon: i64,
  pub acc: i64,
  pub specialskill: i64,
  pub skill_pa_fame: i64,
}

// See [Wonder_Api_ScorechallengeBestscorePartyPassiveSkillInfoResponseDto_Fields]
// See [Wonder_Api_BasicBestScorePartyPassiveSkillInfoResponseDto_Fields]
#[derive(Debug, Serialize, Deserialize)]
pub struct ScoreChallengeBestscorePartyPassiveSkillInfoResponse {
  pub skill_id: i64,
  pub member_id: i64,
}

#[derive(Debug, Deserialize)]
pub struct ScoreChallengeBestScorePartyRequest {
  pub user_no: i32,
  pub scorechallengeid: i32,
}

/// The team that made a best score, saved with the score (`user_score_challenge_best.party`)
/// because the player may change the team afterwards.
#[derive(Debug, Serialize, Deserialize)]
pub struct BestScorePartySnapshot {
  pub strength: i32,
  pub party: ScoreChallengeBestScoreParty,
  pub member: Vec<BestScorePartyMember>,
}

/// Assist master id: since the assists are owned (user_assists), teams keep `assist_id * 100 + 1`.
fn assist_master_id(id: i64) -> i32 {
  (if id > 99_999_999 { id / 100 } else { id }) as i32
}

/// The team [party_no] as it fights now, with master ids (another player's client does not have
/// the members, weapons or accessories), for the ranking's "best score team".
pub async fn best_score_party_snapshot(
  client: &deadpool_postgres::Client,
  user_id: UserId,
  party_no: i64,
) -> anyhow::Result<BestScorePartySnapshot> {
  let mut party = crate::api::battle::fetch_battle_party(client, user_id, party_no).await?;
  let members = FetchUserMembersIn::new(client).await?.run(user_id, &party.member_ids()).await?;
  crate::api::party_info::set_form_strengths(std::slice::from_mut(&mut party), &members);

  // Weapons and accessories by their master id at their level (`item_id_details`)
  let (weapons, accessories) = crate::api::party::equipment_wire(&crate::api::party::load_equipment(client, user_id).await?);
  let weapons = weapons.iter().map(|weapon| (weapon.id, weapon.weapon_id)).collect::<HashMap<_, _>>();
  let accessories = accessories.iter().map(|accessory| (accessory.id, accessory.accessory_id)).collect::<HashMap<_, _>>();

  Ok(BestScorePartySnapshot {
    strength: party.party_forms.iter().map(|form| form.strength).sum(),
    party: ScoreChallengeBestScoreParty {
      party_forms: party
        .party_forms
        .iter()
        .map(|form| ScoreChallengeBestscorePartyFormInfoResponse {
          form_no: form.form_no,
          main: form.main,
          sub1: form.sub1,
          sub2: form.sub2,
          weapon: weapons.get(&form.weapon).copied().unwrap_or(0),
          acc: accessories.get(&form.acc).copied().unwrap_or(0),
          specialskill: form.specialskill.special_skill_id as i64,
          skill_pa_fame: form.skill_pa_fame_master,
        })
        .collect(),
      assist: assist_master_id(party.assist),
      sub_assists: party.sub_assists.iter().map(|id| assist_master_id(*id)).collect(),
      party_passive_skill: ScoreChallengeBestscorePartyPassiveSkillInfoResponse {
        skill_id: party.party_passive_skill.skill_id,
        member_id: party.party_passive_skill.user_member_id,
      },
    },
    member: members
      .iter()
      .map(|member| BestScorePartyMember { member_id: member.id as i64, lv: member.level(), ex_flg: 0 })
      .collect(),
  })
}

/// The ranking's "best score team": the team of the player's highest score in that arena (any
/// difficulty), as it was in that battle.
pub async fn score_challenge_best_score_party(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<ScoreChallengeBestScorePartyRequest>,
) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  // The ranking only lists players of this server, by their user id
  let user_id = if params.user_no > 0 { UserId::new(params.user_no as i64) } else { session.user_id };
  let score_challenge_id = if params.scorechallengeid > 0 {
    params.scorechallengeid
  } else {
    current_score_challenge(Utc::now())
  };
  let stage_ids = arena_stages(score_challenge_id).iter().map(|(id, _)| *id).collect::<Vec<_>>();

  #[rustfmt::skip]
  let saved = client.query_opt(/* language=postgresql */ r#"
    select party from user_score_challenge_best
    where user_id = $1 and quest_id = any($2) and party is not null
    order by best_score desc
    limit 1
  "#, &[&user_id, &stage_ids]).await.context("failed to read the best score team")?
    .and_then(|row| serde_json::from_value::<BestScorePartySnapshot>(row.get(0)).ok());
  let snapshot = match saved {
    Some(snapshot) => snapshot,
    // Scores from before the team was saved: show the first team
    None => best_score_party_snapshot(&client, user_id, 1).await?,
  };

  let arena = load_arena(&client, user_id, score_challenge_id).await?;
  #[rustfmt::skip]
  let user = client.query_opt(/* language=postgresql */ r#"
    select coalesce(username, ''), favorite_member from users where id = $1
  "#, &[&user_id]).await.context("failed to read user")?;
  info!(%user_id, score_challenge_id, total = arena.total(), "arena best score team");

  Ok(Unsigned(ScoreChallengeBestScorePartyResponse {
    user_name: user.as_ref().map(|row| row.get(0)).unwrap_or_default(),
    icon: user.as_ref().map(|row| row.get(1)).unwrap_or(0),
    rank: if arena.total() > 0 { 1 } else { 0 },
    bestscore: clamp_score(arena.total()),
    party_name: String::new(),
    strength: snapshot.strength,
    party: snapshot.party,
    member: snapshot.member,
  }))
}

// See [Wonder_Api_ScorechallengestartResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ScoreChallengeStartResponse {
  pub party: BattleParty,
  pub members: Vec<BattleMember>,
}

impl CallCustom for ScoreChallengeStartResponse {}

#[derive(Debug, Deserialize)]
pub struct ScoreChallengeStartRequest {
  #[serde(with = "crate::bool_as_int")]
  pub is_practice: bool,
  pub quest_id: i32,
  #[serde(rename = "party_no")]
  pub party_id: i32,
}


// See [Wonder_Api_ScorechallengeresultResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ScoreChallengeResultResponse {
  /// How many challenges to deduct?
  pub challengenum: i32,
  pub reward: Vec<ScoreChallengeResultReward>,
  pub totalrewardids: Vec<i32>,
  pub rank: i32,
  pub ranktype: i32,
  #[serde(rename = "inRankingPeriod")]
  pub in_ranking_period: i32,
  pub totalscore: i32,
  pub previous_bestscore: i32,
  pub bestscore: i32,
  pub modescore: i32,
}

impl CallCustom for ScoreChallengeResultResponse {}

// See [Wonder_Api_ScorechallengeresultRewardResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ScoreChallengeResultReward {
  pub itemtype: i32,
  pub itemid: i64,
  pub itemnum: i32,
  pub rewardtype: i32,
}

// body={"quest_id": "320391", "memcheckcount": "0", "score": "958528312", "party_no": "1", "seed": "958527983", "original_score": "727"}
#[derive(Debug, Deserialize)]
pub struct ScoreChallengeResultRequest {
  pub quest_id: i32,
  pub memcheckcount: i32,
  // See [_vst_an$$fhmcQTT]
  /// `decrypted_score = score ^ seed`.
  pub score: i64,
  pub party_no: i32,
  pub seed: i64,
  pub original_score: i32,
}


// See [Wonder_Api_ScorechallengeMissionResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ScoreChallengeMissionResponse {
  pub best_score_info: Vec<ScoreChallengeMissionBestScoreInfo>,
  pub display_best_score_info: Vec<ScoreChallengeMissionDisplayBestScoreInfo>,
}

impl CallCustom for ScoreChallengeMissionResponse {}

// See [Wonder_Api_ScorechallengeMissionDisplayBestScoreInfoResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ScoreChallengeMissionDisplayBestScoreInfo {
  pub elemental: String,
  pub best_score: i32,
  pub previous_best_score: i32,
}

/// Arena missions: for each element, the best arena total among the arenas of that element.
pub async fn score_challenge_mission(state: Arc<AppState>, session: Arc<Session>) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let bests = element_bests(&client, session.user_id).await?;
  let mut best_score_info = Vec::new();
  for element in MISSION_ELEMENTS {
    let (score, arena) = bests.get(*element).copied().unwrap_or((0, 0));
    best_score_info.push(ScoreChallengeMissionBestScoreInfo {
      elemental: element.to_string(),
      scorechallenge_id: arena,
      best_score: clamp_score(score),
      reward_type: 0,
    });
  }
  // Each entry here pops up "Arena Best Score Updated": the bests are already shown at the result
  Ok(Unsigned(ScoreChallengeMissionResponse { best_score_info, display_best_score_info: vec![] }))
}

// See [Wonder_Api_ScorechallengeMissionListResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ScoreChallengeMissionListResponse {
  pub scorechallenge_mission_list: Vec<ScoreChallengeMissionListInfo>,
}

impl CallCustom for ScoreChallengeMissionListResponse {}

// See [Wonder_Api_ScorechallengeMissionListInfoResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct ScoreChallengeMissionListInfo {
  pub mission_id: i32,
  pub achieve_flag: i32,
}

pub async fn score_challenge_mission_list(state: Arc<AppState>, session: Arc<Session>) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let bests = element_bests(&client, session.user_id).await?;
  Ok(Unsigned(ScoreChallengeMissionListResponse {
    scorechallenge_mission_list: get_master_manager()
      .get_master("scorechallenge_mission")
      .iter()
      .map(|row| {
        let best = row["attribute"].as_str().and_then(|element| bests.get(element)).map(|(score, _)| *score).unwrap_or(0);
        ScoreChallengeMissionListInfo {
          mission_id: int(row, "id"),
          achieve_flag: (best >= int(row, "score") as i64) as i32,
        }
      })
      .collect(),
  }))
}

const MISSION_ELEMENTS: &[&str] = &["fire", "water", "wind", "earth", "thunder", "light", "cursed"];

/// Element of an arena: the element of its stages' boss.
fn arena_element(score_challenge_id: i32) -> Option<&'static str> {
  get_master_manager()
    .get_master("scorechallenge_stage")
    .iter()
    .find(|row| int(row, "scorechallenge_id") == score_challenge_id)
    .and_then(|row| row["attr1"].as_str())
    .filter(|element| MISSION_ELEMENTS.contains(element))
}

/// Best arena total (sum of the three modes' bests) by element, with the arena it was made in.
async fn element_bests<'a>(executor: impl Into<QueryExecutor<'a>>, user_id: UserId) -> anyhow::Result<HashMap<String, (i64, i32)>> {
  let executor = executor.into();
  #[rustfmt::skip]
  let rows = executor.client().query(/* language=postgresql */ r#"
    select quest_id, best_score from user_score_challenge_best where user_id = $1 and quest_id > 0
  "#, &[&user_id]).await.context("failed to read arena scores")?;
  let mut totals = HashMap::<i32, [i64; 3]>::new();
  for row in &rows {
    if let Some((arena, mode, _)) = arena_of_stage(row.get(0)) {
      if (1..=3).contains(&mode) {
        let best = &mut totals.entry(arena).or_default()[(mode - 1) as usize];
        *best = (*best).max(row.get(1));
      }
    }
  }
  let mut bests = HashMap::<String, (i64, i32)>::new();
  for (arena, modes) in totals {
    let Some(element) = arena_element(arena) else { continue };
    let total = modes.iter().sum::<i64>();
    let entry = bests.entry(element.to_owned()).or_insert((0, arena));
    if total > entry.0 {
      *entry = (total, arena);
    }
  }
  Ok(bests)
}

/// Arena missions of [element] reached when its best goes from [before] to [after].
fn arena_mission_rewards(element: &str, before: i64, after: i64) -> Vec<(i32, i64, i32)> {
  get_master_manager()
    .get_master("scorechallenge_mission")
    .iter()
    .filter(|row| row["attribute"].as_str() == Some(element))
    .filter(|row| {
      let needed = int(row, "score") as i64;
      before < needed && needed <= after
    })
    .flat_map(|row| {
      info!(mission_id = int(row, "id"), element, "arena mission reached");
      row["pack_id"].as_str().and_then(get_pack).map(pack_contents).unwrap_or_default()
    })
    .collect()
}

// See [Wonder_Api_EventScorechallengeLogRequest_Fields]
#[derive(Debug, Deserialize)]
pub struct ScoreChallengeLogRequest {
  // The client does not always send these: it is only a battle log, so don't fail without them
  #[serde(default)]
  pub event_id: Option<i32>,
  #[serde(default)]
  pub stage_id: Option<i32>,
  #[serde(rename = "party_no", default)]
  pub party_id: Option<i32>,
  #[serde(default)]
  pub log: String,
}

pub async fn score_challenge_log(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<ScoreChallengeLogRequest>,
) -> anyhow::Result<impl IntoHandlerResponse> {
  let client = state.get_database_client().await?;
  let log = crate::api::battle::BattleLog {
    kind: "scorechallenge",
    event_id: params.event_id,
    quest_id: params.stage_id,
    party_no: params.party_id,
    room_no: None,
    log: params.log,
  };
  crate::api::battle::save_battle_log(&client, session.user_id, &log).await?;

  // See [Wonder_Api_EventScorechallengeLogResponseDto_Fields]
  Ok(Unsigned(()))
}

// ---------------------------------------------------------------------------------------------
// Battle Arena (score challenge): 3 attempts a day, a best score per difficulty, and the total of
// the three bests unlocks the arena's score rewards (Arena Medals and more). The boss is not meant
// to die: the score is the damage dealt before time runs out. With a single player, the ranking
// only has the player.

const DAILY_ATTEMPTS: i32 = 3;

fn int(row: &Value, key: &str) -> i32 {
  row[key].as_str().and_then(|v| v.parse().ok()).unwrap_or(0)
}

/// The arena the game shows: the last one that has started (they all ended when the game closed).
pub(crate) fn current_score_challenge(now: DateTime<Utc>) -> i32 {
  get_master_manager()
    .get_master("scorechallenge")
    .iter()
    .filter_map(|row| Some((parse_master_date(row["start_at"].as_str()?)?, int(row, "scorechallenge_id"))))
    .filter(|(start, _)| *start <= now)
    .max()
    .map(|(_, id)| id)
    .unwrap_or(0)
}

/// Stages of an arena as (stage id, mode: 1 normal, 2 hard, 3 very hard).
fn arena_stages(score_challenge_id: i32) -> Vec<(i32, i32)> {
  get_master_manager()
    .get_master("scorechallenge_stage")
    .iter()
    .filter(|row| int(row, "scorechallenge_id") == score_challenge_id)
    .map(|row| (int(row, "id"), int(row, "mode")))
    .collect()
}

fn arena_of_stage(quest_id: i32) -> Option<(i32, i32, i64)> {
  get_master_manager()
    .get_master("scorechallenge_stage")
    .iter()
    .find(|row| int(row, "id") == quest_id)
    .map(|row| {
      (
        int(row, "scorechallenge_id"),
        int(row, "mode"),
        row["pack_id"].as_str().and_then(|v| v.parse().ok()).unwrap_or(0),
      )
    })
}

struct ArenaState {
  /// Best score by mode (index 0 = normal)
  best: [i64; 3],
  used_today: i32,
}

impl ArenaState {
  fn total(&self) -> i64 {
    self.best.iter().sum()
  }

  fn attempts_left(&self) -> i32 {
    (DAILY_ATTEMPTS - self.used_today).max(0)
  }
}

async fn load_arena<'a>(executor: impl Into<QueryExecutor<'a>>, user_id: UserId, score_challenge_id: i32) -> anyhow::Result<ArenaState> {
  let executor = executor.into();
  let stages = arena_stages(score_challenge_id);
  let ids = stages.iter().map(|(id, _)| *id).collect::<Vec<_>>();
  #[rustfmt::skip]
  let rows = executor.client().query(/* language=postgresql */ r#"
    select quest_id, best_score from user_score_challenge_best where user_id = $1 and quest_id = any($2)
  "#, &[&user_id, &ids]).await.context("failed to read arena scores")?;
  let scores = rows.iter().map(|row| (row.get::<_, i32>(0), row.get::<_, i64>(1))).collect::<HashMap<_, _>>();
  let mut best = [0i64; 3];
  for (id, mode) in &stages {
    if (1..=3).contains(mode) {
      best[(*mode - 1) as usize] = best[(*mode - 1) as usize].max(scores.get(id).copied().unwrap_or(0));
    }
  }
  let progress = load_progress(executor.client(), user_id).await?;
  let used_today = ids.iter().filter_map(|id| progress.get(id)).map(|entry| entry.daily_count).sum();
  Ok(ArenaState { best, used_today })
}

fn clamp_score(score: i64) -> i32 {
  score.clamp(0, i32::MAX as i64) as i32
}

pub async fn score_challenge_info(state: Arc<AppState>, session: Arc<Session>) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let arena = load_arena(&client, session.user_id, current_score_challenge(Utc::now())).await?;
  Ok(Unsigned(ScoreChallengeInfoResponse {
    challengenum: arena.attempts_left(),
    normalscore: clamp_score(arena.best[0]),
    hardscore: clamp_score(arena.best[1]),
    veryhardscore: clamp_score(arena.best[2]),
    totalscore: clamp_score(arena.total()),
    rank: if arena.total() > 0 { 1 } else { 0 },
    in_ranking_period: 1,
    beforeinfo: vec![],
    best_score_info: vec![],
  }))
}

pub async fn score_challenge_ranking(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<ScoreChallengeRankingRequest>,
) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let arena = load_arena(&client, session.user_id, current_score_challenge(Utc::now())).await?;
  #[rustfmt::skip]
  let user = client.query_one(/* language=postgresql */ r#"
    select coalesce(username, ''), favorite_member, honor from users where id = $1
  "#, &[&session.user_id]).await.context("failed to read user")?;
  let ranking = if arena.total() > 0 {
    vec![ScoreChallengeRanking {
      user_no: session.user_id.to_string(),
      icon: user.get(1),
      name: user.get(0),
      score: clamp_score(arena.total()),
      rank: 1,
      scoremode: params.mode,
      honor_id: user.get(2),
    }]
  } else {
    vec![]
  };
  Ok(Unsigned(ScoreChallengeRankingResponse { ranking }))
}

pub async fn score_challenge_start(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<ScoreChallengeStartRequest>,
) -> impl IntoHandlerResponse {
  let client = state.pool.get().await.context("failed to get database connection")?;

  // A real attempt (not a practice) uses one of the day's attempts. With none left, the battle
  // still runs but counts as a practice (no score, no rewards), so the client does not get stuck.
  let mut is_practice = params.is_practice;
  if !is_practice {
    let arena = load_arena(&client, session.user_id, current_score_challenge(Utc::now())).await?;
    if arena.attempts_left() > 0 {
      record_quest(&client, session.user_id, params.quest_id, 1, [false; 3]).await?;
    } else {
      warn!(quest_id = params.quest_id, "no arena attempts left today, counting the battle as practice");
      is_practice = true;
    }
  }
  #[rustfmt::skip]
  client.execute(/* language=postgresql */ r#"
    insert into user_score_challenge_runs (user_id, quest_id, is_practice) values ($1, $2, $3)
    on conflict (user_id) do update set quest_id = excluded.quest_id, is_practice = excluded.is_practice, started_at = now()
  "#, &[&session.user_id, &params.quest_id, &is_practice]).await.context("failed to save arena run")?;
  info!(quest_id = params.quest_id, is_practice, "arena battle started");

  // Same members and stats (affinity, Trial) as the other battles
  let (party, members) = crate::api::battle::battle_party_members(&client, session.user_id, params.party_id as i64).await?;

  Ok(Unsigned(ScoreChallengeStartResponse { party, members }))
}

pub async fn score_challenge_result(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<ScoreChallengeResultRequest>,
) -> anyhow::Result<impl IntoHandlerResponse> {
  let score = (params.score ^ params.seed) as i32;
  if score != params.original_score {
    warn!(score, original_score = params.original_score, "arena score check failed, using the decrypted score");
  }
  let score = score.max(0) as i64;
  let (score_challenge_id, mode, stage_pack) = arena_of_stage(params.quest_id).context("unknown arena stage")?;

  let mut client = state.get_database_client().await?;
  // The team of this battle, saved with the score if it is a new best (the ranking shows it)
  let party = match best_score_party_snapshot(&client, session.user_id, params.party_no as i64).await {
    Ok(snapshot) => serde_json::to_value(snapshot).ok(),
    Err(error) => {
      warn!(?error, party_no = params.party_no, "could not read the arena team");
      None
    }
  };
  let transaction = client.transaction().await.context("failed to start transaction")?;
  #[rustfmt::skip]
  let practice = transaction.query_opt(/* language=postgresql */ r#"
    delete from user_score_challenge_runs where user_id = $1 returning is_practice
  "#, &[&session.user_id]).await.context("failed to read arena run")?
    .map(|row| row.get::<_, bool>(0))
    .unwrap_or(false);

  let before = load_arena(&transaction, session.user_id, score_challenge_id).await?;
  let element = arena_element(score_challenge_id);
  let element_before = match element {
    Some(element) => element_bests(&transaction, session.user_id).await?.get(element).map(|(score, _)| *score).unwrap_or(0),
    None => 0,
  };
  let previous_best = before.best.get((mode - 1).clamp(0, 2) as usize).copied().unwrap_or(0);
  let mut reward = Vec::new();
  let mut total_reward_ids = Vec::new();
  let mut remote = Vec::new();
  let mut wallet = Wallet::load(&transaction, session.user_id).await?;
  let after = if practice {
    before
  } else {
    #[rustfmt::skip]
    transaction.execute(/* language=postgresql */ r#"
      insert into user_score_challenge_best (user_id, quest_id, best_score, party) values ($1, $2, $3, $4)
      on conflict (user_id, quest_id) do update
        set best_score = greatest(user_score_challenge_best.best_score, excluded.best_score),
            -- A best from before the teams were saved takes the first team used afterwards
            party = case when excluded.best_score >= user_score_challenge_best.best_score
                      then coalesce(excluded.party, user_score_challenge_best.party)
                      else coalesce(user_score_challenge_best.party, excluded.party) end,
            updated_at = now()
    "#, &[&session.user_id, &params.quest_id, &score, &party]).await.context("failed to save arena score")?;
    let after = load_arena(&transaction, session.user_id, score_challenge_id).await?;

    // Participation reward (Arena Medals), then the score rewards reached for the first time
    let mut items = Vec::new();
    for item in get_pack(&stage_pack.to_string()).map(pack_contents).unwrap_or_default() {
      reward.push(ScoreChallengeResultReward { itemtype: item.0, itemid: item.1, itemnum: item.2, rewardtype: 1 });
      items.push(item);
    }
    for row in get_master_manager().get_master("scorechallenge_reward_achievement") {
      if int(row, "scorechallenge_id") != score_challenge_id {
        continue;
      }
      let needed = int(row, "score") as i64;
      if before.total() < needed && needed <= after.total() {
        total_reward_ids.push(int(row, "id"));
        for item in row["pack_id"].as_str().and_then(get_pack).map(pack_contents).unwrap_or_default() {
          reward.push(ScoreChallengeResultReward { itemtype: item.0, itemid: item.1, itemnum: item.2, rewardtype: 2 });
          items.push(item);
        }
      }
    }
    // Arena missions of the arena's element (granted without showing in this result)
    if let Some(element) = element {
      let element_after = element_bests(&transaction, session.user_id).await?.get(element).map(|(score, _)| *score).unwrap_or(0);
      items.extend(arena_mission_rewards(element, element_before, element_after));
    }
    remote.extend(grant_items(&transaction, session.user_id, &mut wallet, &items).await?);
    after
  };
  wallet.save(&transaction, session.user_id).await?;
  transaction.commit().await.context("failed to commit transaction")?;
  info!(quest_id = params.quest_id, score, practice, total = after.total(), "arena battle finished");

  let mut response = CallResponse::new_success(Box::new(ScoreChallengeResultResponse {
    // The game subtracts this from the attempts it shows (3 left made it show 0/3 after a practice)
    challengenum: if practice { 0 } else { 1 },
    reward,
    totalrewardids: total_reward_ids,
    rank: if after.total() > 0 { 1 } else { 0 },
    ranktype: 1,
    in_ranking_period: 1,
    totalscore: clamp_score(after.total()),
    previous_bestscore: clamp_score(previous_best),
    bestscore: clamp_score(previous_best.max(if practice { 0 } else { score })),
    // The Arena panel keeps the higher of its record and this as the mode's best, without
    // looking at practice: a practice above the record showed as the new best until reloading
    modescore: clamp_score(if practice { score.min(previous_best) } else { score }),
  }));
  response.remote.extend(remote);
  response.remote.extend(wallet.to_remote_data());
  Ok(Unsigned(response))
}
