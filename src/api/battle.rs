use crate::api::quest::finish::finish_quest_battle;
use crate::api::battle_multi::{BattleCharacterLove, BattleClearReward, BattleMemberExp};
use crate::api::master_all::get_master_manager;
use crate::api::party_info::{Party, PartyPassiveSkillInfo};
use crate::api::quest::quest_hunting::BattleReward;
use crate::api::quest::stage::stage_info;
use crate::api::quest::QuestRewardItem;
use crate::api::surprise::BasicBattlePartyForm;
use crate::api::{ApiRequest, RemoteData, RemoteDataItemType};
use crate::blob::IntoRemoteData;
use crate::call::{CallCustom, CallResponse};
use crate::extractor::Params;
use crate::handler::{IntoHandlerResponse, Unsigned};
use crate::item::UpdateItemCountBy;
use crate::member::{
  FetchUserMemberSkillsIn, FetchUserMembersIn, FetchUserParty,
};
use crate::user::overrides::FetchUserOverrides;
use crate::user::session::Session;
use crate::user::wallet::Wallet;
use crate::AppState;
use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use tracing::{debug, info, warn};

// See [Wonder_Api_BattlestartMembersResponseDto_Fields]
// See [Wonder_Api_SurpriseQuestStartMembersResponseDto_Fields]
// See [Wonder_Api_ScorechallengestartMembersResponseDto_Fields]
// See [Wonder_Api_MarathonMultiStartMembersResponseDto_Fields]
// See [Wonder_Api_MarathonSingleStartMembersResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BattleMember {
  pub id: i32,
  pub lv: i32,
  pub exp: i32,
  pub member_id: i64,
  pub ac_skill_id_a: i64,
  pub ac_skill_lv_a: i32,
  pub ac_skill_val_a: i32,
  pub ac_skill_id_b: i64,
  pub ac_skill_lv_b: i32,
  pub ac_skill_val_b: i32,
  pub ac_skill_id_c: i64,
  pub ac_skill_lv_c: i32,
  pub ac_skill_val_c: i32,
  pub hp: i32,
  pub magicattack: i32,
  pub defense: i32,
  pub magicdefence: i32,
  pub agility: i32,
  pub dexterity: i32,
  pub luck: i32,
  pub limit_break: i32,
  pub character_id: i64,
  pub passiveskill: i64,
  pub specialattack: i64,
  pub resist_state: i32,
  pub resist_attr: i64,
  pub attack: i32,
  pub ex_flg: i32,
  pub is_undead: i32,
  pub special_skill_lv: i32,
}

// See [Wonder_Api_BattlestartResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BattleStartResponse {
  pub chest: String,
  pub party: BattleParty,
  pub members: Vec<BattleMember>,
}

impl CallCustom for BattleStartResponse {}

// See [Wonder_Api_BattlestartPartyResponseDto_Fields]
// See [Wonder_Api_ScorechallengestartPartyResponseDto_Fields]
// See [Wonder_Api_MarathonMultiStartPartyResponseDto_Fields]
// See [Wonder_Api_MarathonSingleStartPartyResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BattleParty {
  pub party_forms: [BasicBattlePartyForm; 5],
  pub assist: i32,
  pub sub_assists: Vec<i32>,
  pub party_passive_skill: PartyPassiveSkillInfo,
}

#[derive(Debug, Deserialize)]
pub struct BattleStartRequest {
  pub quest_id: i32,
  #[serde(rename = "party_no")]
  pub party_id: i32,
  pub auto_progression_info: AutoProgressionInfo,
}

#[derive(Debug, Deserialize)]
pub struct AutoProgressionInfo {
  pub is_start: bool,
  pub stop_setting: i32,
  pub incomplete_setting: i32,
}

/// Takes the stamina a quest costs (times [ratio]) from the wallet.
/// The client checks stamina before starting, so if the server has less (out of sync) it takes
/// what there is instead of failing the battle.
pub async fn pay_quest_stamina(
  client: &deadpool_postgres::Client,
  session: &Session,
  quest_id: i32,
  ratio: i32,
) -> anyhow::Result<Vec<RemoteData>> {
  let Some(stage) = stage_info(quest_id) else {
    warn!(?quest_id, "unknown quest stage, no stamina taken");
    return Ok(Vec::new());
  };
  let cost = stage.stamina as i64 * ratio.max(1) as i64;
  let mut wallet = Wallet::load(client, session.user_id).await?;
  if (wallet.stamina as i64) < cost {
    warn!(?quest_id, ?cost, stamina = wallet.stamina, "not enough stamina on the server, taking what there is");
  }
  let taken = cost.min(wallet.stamina as i64);
  wallet.add(RemoteDataItemType::Stamina, -taken)?;
  wallet.save(client, session.user_id).await?;
  info!(?quest_id, ?cost, stamina = wallet.stamina, "stamina spent");
  Ok(wallet.to_remote_data())
}

/// Adds the eris earned in a quest. Returns remote data with the new wallet.
pub async fn pay_quest_money(
  client: &deadpool_postgres::Client,
  session: &Session,
  money: i64,
) -> anyhow::Result<Vec<RemoteData>> {
  let mut wallet = Wallet::load(client, session.user_id).await?;
  wallet.add(RemoteDataItemType::Money, money)?;
  wallet.save(client, session.user_id).await?;
  Ok(wallet.to_remote_data())
}

/// [stamina]: quest id and stamina multiplier to charge, if the battle costs stamina.
/// Main quest 1-1's reward lots, sent for every quest. Sending each quest's own lots (from
/// `battle_wave`) left every battle loading forever.
const FALLBACK_CHEST: &str = "10101111,10101120,10101131";

pub async fn make_battle_start(
  state: &AppState,
  session: &Session,
  party_id: i32,
  stamina: Option<(i32, i32)>,
) -> impl IntoHandlerResponse + use<> {
  make_battle_start_with(state, session, party_id, stamina, false, Vec::new()).await
}

/// [fame_quest]: adds the members' fame ranks to their stats. [extra_remote] goes with the response.
pub async fn make_battle_start_with(
  state: &AppState,
  session: &Session,
  party_id: i32,
  stamina: Option<(i32, i32)>,
  fame_quest: bool,
  extra_remote: Vec<RemoteData>,
) -> impl IntoHandlerResponse + use<> {
  let client = state
    .get_database_client()
    .await
    .context("failed to get database connection")?;
  let stamina_remote = match stamina {
    Some((quest_id, ratio)) => pay_quest_stamina(&client, session, quest_id, ratio).await?,
    None => Vec::new(),
  };
  let (party, members) = battle_party_members_with(&client, session.user_id, party_id as i64, fame_quest).await?;

  // The quest's own lots (quest_chest) left every battle loading forever; these always work
  let mut response = CallResponse::new_success(Box::new(BattleStartResponse {
    chest: FALLBACK_CHEST.to_owned(),
    party,
    members,
  }));
  response.remote.extend(stamina_remote);
  response.remote.extend(extra_remote);
  Ok(Unsigned(response))
}

/// A party and its members as a battle start sends them.
pub async fn battle_party_members(
  client: &deadpool_postgres::Client,
  user_id: crate::user::id::UserId,
  party_id: i64,
) -> anyhow::Result<(BattleParty, Vec<BattleMember>)> {
  battle_party_members_with(client, user_id, party_id, false).await
}

/// [fame_quest]: Fame Quests add the members' fame ranks to their stats.
pub async fn battle_party_members_with(
  client: &deadpool_postgres::Client,
  user_id: crate::user::id::UserId,
  party_id: i64,
  fame_quest: bool,
) -> anyhow::Result<(BattleParty, Vec<BattleMember>)> {
  let party = fetch_battle_party(client, user_id, party_id).await?;

  // We must send only members that are used in the party, otherwise hardlock occurs
  #[rustfmt::skip]
  let mut members = FetchUserMembersIn::new(client)
    .await?
    .run(user_id, &party.member_ids())
    .await?;
  FetchUserMemberSkillsIn::new(client)
    .await?
    .run(user_id, &mut members.iter_mut().collect::<Vec<_>>())
    .await?;

  // Affinity and Trial of the Ancients bonuses: the game shows them on the character sheet but
  // fights with the stats sent here
  let bonuses = crate::api::character_enhance::character_bonuses(client, user_id).await?;
  let members = members
    .into_iter()
    .filter_map(|member| {
      let fame = if fame_quest { crate::api::fame::fame_quest_bonus(&member) } else { [0; 5] };
      let mut battle_member = member.to_battle_member(party.form_of(member.id)?);
      battle_member.hp += fame[0];
      battle_member.attack += fame[1];
      battle_member.magicattack += fame[2];
      battle_member.defense += fame[3];
      battle_member.magicdefence += fame[4];
      Some(battle_member)
    })
    .map(|mut member| {
      if let Some(bonus) = bonuses.get(&member.character_id) {
        member.hp += bonus[0];
        member.attack += bonus[1];
        member.magicattack += bonus[2];
        member.defense += bonus[3];
        member.magicdefence += bonus[4];
        member.agility += bonus[5];
        member.dexterity += bonus[6];
        member.luck += bonus[7];
      }
      member
    })
    .collect();
  Ok((party.to_battle_party(), members))
}

/// A party as it fights: without the slots the player's rank has not unlocked yet.
pub async fn fetch_battle_party(
  client: &deadpool_postgres::Client,
  user_id: crate::user::id::UserId,
  party_id: i64,
) -> anyhow::Result<Party> {
  let mut party = FetchUserParty::new(client).await?.run(user_id, party_id).await?;
  let progress = crate::user::progress::PlayerProgress::load(client, user_id).await?;
  party.restrict_to_rank(progress.rank);
  party.drop_repeated_members();
  party.fix_special_skills();
  Ok(party)
}

// quest_id=101011
// party_no=1
// auto_progression_info={"is_start":false,"stop_setting":0,"incomplete_setting":0}
pub async fn battle_start(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<BattleStartRequest>,
) -> impl IntoHandlerResponse {
  make_battle_start(&state, &session, params.party_id, Some((params.quest_id, 1))).await
}

#[derive(Debug, Deserialize)]
pub struct LiveMember {
  pub id: i64,
  pub hp: i32,
  pub form_no: i32,
}

#[derive(Debug, Deserialize)]
pub struct ResumeInfo {
  pub resumeMembers: Vec<ResumeMember>,
  pub assistRemainCount: i32,
  pub assistCoolTime: i32,
  pub reportInfo: ReportInfo,
}

// See [Wonder_Battle_ResumeReportInfo_Fields]
#[derive(Debug, Deserialize)]
pub struct ReportInfo {
  pub PendingBonusIds: Vec<i32>,
  pub SuccessBonusIds: Vec<i32>,
}

// See [Wonder_Battle_ResumeMember_Fields]
#[derive(Debug, Deserialize)]
pub struct ResumeMember {
  pub memberId: i64,
  pub spLevel: f32,
  pub skill1Time: i32,
  pub skill2Time: i32,
  pub stateInfoArray: Vec<StateInfo>,
  pub CurrentAgiLevel: f32,
  pub CurrentAgiLevelSecondary: f32,
  pub PassiveInfoArray: Vec<ResumePassiveInfo>,
}

// See [Wonder_Battle_StateInfo_Fields]
#[derive(Debug, Deserialize)]
pub struct StateInfo {
  pub skillId: i64,
  pub AffectValue: i32,
  pub SecondaryAffectValue: i32,
  pub TertiaryAffectValue: i32,
  pub Accuracy: i32,
  pub Attr: String,
  pub TargetNum: i32,
  pub Type: String,
  pub AffectTurn: i32,
  pub AffectTime: f32,
  pub Target: String,
  pub ShakeMode: String,
  pub EffectSize: i32,
  pub BuffRank: i32,
  pub IsBlow: bool,
  pub IsWater: bool,
  pub PassedTime: f32,
  pub AdditionalTime: f32,
  pub Remain: i32,
  pub IntervalTime: f32,
  pub UnitId: i32,
}

// See [Wonder_Battle_ResumePassiveInfo_Fields]
#[derive(Debug, Deserialize)]
pub struct ResumePassiveInfo {
  pub SkillId: i64,
  pub ExecuteCount: i32,
  pub NeedCount: i32,
  pub RemainCount: i32,
  pub PassiveCount: i32,
  pub MaxStackCount: i32,
  pub StackCount: i32,
}

// wave=2
// livemembers=[{"id":11,"hp":245,"form_no":1},{"id":12,"hp":252,"form_no":2},{"id":10,"hp":208,"form_no":3}]
// battletime=12
// resume_info={"resumeMembers":[{"memberId":1001100,"spLevel":0.4000000059604645,"skill1Time":0,"skill2Time":0,"stateInfoArray":[],"CurrentAgiLevel":10023.0,"CurrentAgiLevelSecondary":10008.0,"PassiveInfoArray":[]},{"memberId":1011100,"spLevel":0.5,"skill1Time":0,"skill2Time":0,"stateInfoArray":[],"CurrentAgiLevel":10032.0,"CurrentAgiLevelSecondary":5742.0,"PassiveInfoArray":[]},{"memberId":1064217,"spLevel":0.6000000238418579,"skill1Time":18,"skill2Time":0,"stateInfoArray":[],"CurrentAgiLevel":10005.0,"CurrentAgiLevelSecondary":34.5,"PassiveInfoArray":[]}],"assistRemainCount":0,"assistCoolTime":0,"reportInfo":{"PendingBonusIds":[],"SuccessBonusIds":[]}}
pub async fn battle_wave_result(request: ApiRequest) -> impl IntoHandlerResponse {
  let wave: i32 = request.body["wave"].parse().unwrap();
  let live_members: Vec<LiveMember> = serde_json::from_str(&request.body["livemembers"]).unwrap();
  let battle_time: i64 = request.body["battletime"].parse().unwrap();
  let resume_info: ResumeInfo = serde_json::from_str(&request.body["resume_info"]).unwrap();

  let response: CallResponse<dyn CallCustom> = CallResponse::new_success(Box::new(json!({
    "chest": 10101120
  })));
  Ok(Unsigned(response))
}

// See [Wonder_Api_ResultResponseDto_Fields]
// See [Wonder_Api_BattlemarathonquestresultResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct BattleResultResponse {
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
  pub auto_progression_result: AutoProgressionResultResponse,
  pub firstclear: bool,
}

impl CallCustom for BattleResultResponse {}

#[derive(Debug, Serialize)]
pub struct AutoProgressionResultResponse {
  pub auto_count: i32,
  pub is_continue: bool,
  pub stop_reason: i32,
  pub stamina_all: i32,
  pub reward_all: Vec<BattleReward>,
  pub clearreward_all: Vec<BattleClearReward>,
}

// body={"wave": "3", "party_no": "1", "win": "1", "clearquestmission": "[12,0,0]", "memcheckcount": "0", "quest_id": "104041", "auto_progression_stop": "1"}
#[derive(Debug, Deserialize)]
pub struct BattleResultRequest {
  pub quest_id: i32,
  #[serde(rename = "party_no")]
  pub party_id: i32,
  pub win: i32,
  pub wave: i32,
  pub clearquestmission: Vec<i32>,
  pub auto_progression_stop: i32,
  pub memcheckcount: i32,
}

pub async fn grant_rewards(
  transaction: &deadpool_postgres::Transaction<'_>,
  session: &Session,
  rewards: &[QuestRewardItem],
) -> anyhow::Result<Vec<RemoteData>> {
  let update = UpdateItemCountBy::new(transaction).await?;
  let mut update_items = Vec::new();
  for item in rewards {
    let item = update
      .run(
        session.user_id,
        (RemoteDataItemType::from(item.item_type), item.item_id),
        item.item_num,
      )
      .await
      .context("failed to execute query")?;
    debug!(?item, "granted battle reward");

    update_items.push(item.into_remote_data());
  }

  Ok(update_items.into_iter().flatten().collect())
}

pub async fn apply_reward_multiplier(
  transaction: &deadpool_postgres::Transaction<'_>,
  session: &Session,
  rewards: &mut Vec<QuestRewardItem>,
) -> anyhow::Result<()> {
  let multiplier = FetchUserOverrides::new(transaction)
    .await?
    .run(session.user_id)
    .await?
    .get("battle_reward_multiplier")
    .and_then(|v| v.parse::<f32>().ok());
  if let Some(multiplier) = multiplier {
    info!(?multiplier, "applying battle reward multiplier");
    for item in rewards {
      item.item_num = ((item.item_num as f32) * multiplier).ceil() as i32;
    }
  }

  Ok(())
}

/// [intimacy_gain]: affinity each character in the party earns (saved to the database).
pub async fn make_battle_member_exp_and_character_love(
  party: &Party,
  client: &deadpool_postgres::Client,
  session: &Session,
  intimacy_gain: i32,
) -> anyhow::Result<(Vec<BattleMemberExp>, Vec<BattleCharacterLove>)> {
  // We must send only members that are used in the party, otherwise hardlock occurs
  #[rustfmt::skip]
  let members = FetchUserMembersIn::new(client)
    .await?
    .run(session.user_id, &party.member_ids())
    .await?;

  let characters = party
    .party_forms
    .iter()
    .map(|form| {
      vec![
        members
          .iter()
          .find(|member| member.id == form.main)
          .map(|m| m.prototype.character_id),
        members
          .iter()
          .find(|member| member.id == form.sub1)
          .map(|m| m.prototype.character_id),
        members
          .iter()
          .find(|member| member.id == form.sub2)
          .map(|m| m.prototype.character_id),
      ]
    })
    .flatten()
    .flatten()
    .collect::<Vec<_>>();
  let characters = {
    let mut character_ids = characters.clone();
    character_ids.sort_unstable();
    character_ids.dedup();
    #[rustfmt::skip]
    let statement = client
      .prepare(/* language=postgresql */ r#"
        update user_characters
        set intimacy = intimacy + $3
        where user_id = $1 and character_id = any($2)
        returning character_id, intimacy
      "#)
      .await
      .context("failed to prepare statement")?;
    let rows = client
      .query(&statement, &[&session.user_id, &character_ids, &intimacy_gain.max(0)])
      .await
      .context("failed to execute query")?;
    rows
      .iter()
      .map(|row| {
        let character_id: i64 = row.get(0);
        let intimacy: i32 = row.get(1);
        (character_id, intimacy)
      })
      .filter(|(id, _)| characters.contains(id))
      .collect::<HashMap<_, _>>()
  };

  let member_exp = members
    .iter()
    .map(|member| BattleMemberExp {
      // TODO: I don't know whether client wants user-id or prototype-id here
      member_id: member.id as i64,
      exp: 230,
    })
    .collect();
  let character_love = characters
    .iter()
    .map(|(character_id, intimacy)| BattleCharacterLove {
      character_id: *character_id,
      love: *intimacy,
    })
    .collect();
  Ok((member_exp, character_love))
}

pub async fn battle_result(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<BattleResultRequest>,
) -> impl IntoHandlerResponse {
  let outcome = finish_quest_battle(
    &state,
    &session,
    params.quest_id,
    params.party_id,
    params.win != 0,
    &params.clearquestmission,
  )
  .await?;
  let mut response = CallResponse::new_success(Box::new(BattleResultResponse {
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
    auto_progression_result: AutoProgressionResultResponse {
      auto_count: 0,
      is_continue: false,
      stop_reason: 0,
      stamina_all: 0,
      reward_all: vec![],
      clearreward_all: vec![],
    },
    firstclear: outcome.firstclear,
  }));
  response.remote.extend(outcome.remote);
  Ok(Unsigned(response))
}

// See [Wonder_Api_BattleretireResponseDto_Fields]
pub async fn battle_retire(request: ApiRequest) -> impl IntoHandlerResponse {
  let response: CallResponse<dyn CallCustom> = CallResponse::new_success(Box::new(json!({})));
  Ok(Unsigned(response))
}

// See [Wonder_Api_MarathonSingleStartRequest_Fields]
#[derive(Debug, Deserialize)]
pub struct MarathonSingleStartRequest {
  pub quest_id: i32,
  #[serde(rename = "party_no")]
  pub party_id: i32,
  pub event_id: i32,
  pub ticket_ratio: i32,
}

// See [Wonder_Api_MarathonSingleStartResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct MarathonSingleStartResponse {
  pub chest: String,
  pub party: BattleParty,
  pub members: Vec<BattleMember>,
  pub get_log: bool,
}

impl CallCustom for MarathonSingleStartResponse {}

pub async fn marathon_single_start(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<MarathonSingleStartRequest>,
) -> impl IntoHandlerResponse {
  let mut client = state.pool.get().await.context("failed to get database connection")?;
  let ticket_remote = pay_boss_tickets(
    &mut client,
    &session,
    BOSS_SINGLE_MASTER,
    params.event_id,
    params.quest_id,
    params.ticket_ratio,
  )
  .await?;

  // The result does not repeat the multiplier: remembered for its drops
  BOSS_TICKET_RATIO
    .lock()
    .unwrap()
    .insert(session.user_id, params.ticket_ratio.max(1));

  // Same members and stats (affinity, Trial) as the other battles
  let (party, members) = battle_party_members(&client, session.user_id, params.party_id as i64).await?;

  let mut response = CallResponse::new_success(Box::new(MarathonSingleStartResponse {
    chest: "10101111,10101120,10101131".to_string(),
    party,
    members,
    get_log: true,
  }));
  response.remote.extend(ticket_remote);
  Ok(Unsigned(response))
}

/// Stages of the single and multiplayer event bosses.
pub(crate) const BOSS_SINGLE_MASTER: &str = "event_marathon_quest_stage_boss_single";
pub(crate) const BOSS_MULTI_MASTER: &str = "event_marathon_quest_stage_boss_multi";

/// Takes the boss tickets an event boss costs: the stage's "bossticket" (in [master]) times the
/// multiplier the player chose, of the event's ticket item. Like stamina, the client checks first,
/// so a shortage on the server only takes what there is.
pub(crate) async fn pay_boss_tickets(
  client: &mut deadpool_postgres::Client,
  session: &Session,
  master: &str,
  event_id: i32,
  quest_id: i32,
  ticket_ratio: i32,
) -> anyhow::Result<Vec<RemoteData>> {
  let masters = get_master_manager();
  let cost = masters
    .get_master(master)
    .iter()
    .find(|row| row["id"].as_str() == Some(&quest_id.to_string()))
    .and_then(|row| row["bossticket"].as_str()?.parse::<i32>().ok())
    .unwrap_or(0)
    * ticket_ratio.max(1);
  let ticket_id = masters
    .get_master("event_config")
    .iter()
    .find(|row| row["event_id"].as_str() == Some(&event_id.to_string()))
    .and_then(|row| row["boss_ticket_id"].as_str()?.parse::<i64>().ok());
  let Some(ticket_id) = ticket_id.filter(|_| cost > 0) else {
    warn!(master, event_id, quest_id, "event boss without ticket cost");
    return Ok(Vec::new());
  };

  let transaction = client.transaction().await.context("failed to start transaction")?;
  #[rustfmt::skip]
  let owned: i32 = transaction.query_opt(/* language=postgresql */ r#"
    select quantity from user_items where user_id = $1 and item_type = $2 and item_id = $3
  "#, &[&session.user_id, &(i32::from(RemoteDataItemType::BossTicket) as i64), &ticket_id]).await?
    .map(|row| row.get(0))
    .unwrap_or(0);
  if owned < cost {
    warn!(quest_id, ?owned, ?cost, "not enough boss tickets on the server, taking what there is");
  }
  let item = UpdateItemCountBy::new(&transaction)
    .await?
    .run(session.user_id, (RemoteDataItemType::BossTicket, ticket_id), -cost.min(owned))
    .await?;
  transaction.commit().await.context("failed to commit transaction")?;
  info!(master, event_id, quest_id, ?cost, left = item.quantity, "boss tickets spent");
  Ok(item.into_remote_data())
}

// See [Wonder_Api_MarathonSingleLogRequest_Fields]
#[derive(Debug, Deserialize)]
pub struct MarathonSingleLogRequest {
  pub event_id: i32,
  pub quest_id: i32,
  #[serde(deserialize_with = "crate::serde_compat::comma_separated_string")]
  pub log: Vec<String>,
}

pub async fn marathon_single_log(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<MarathonSingleLogRequest>,
) -> impl IntoHandlerResponse {
  let client = state.get_database_client().await?;
  let log = BattleLog {
    kind: "marathon_single",
    event_id: Some(params.event_id),
    quest_id: Some(params.quest_id),
    party_no: None,
    room_no: None,
    log: params.log.join(","),
  };
  save_battle_log(&client, session.user_id, &log).await?;

  // See [Wonder_Api_MarathonSingleLogResponseDto_Fields]
  Ok(Unsigned(()))
}

/// Battle logs kept per player and kind (only the latest: they are for looking at, not replaying).
const BATTLE_LOGS_KEPT: i64 = 30;

/// A battle log the client uploads after a battle: the party's stats ("party front,<member>,<hp>,
/// ...") and each action by wave ("w1,attack,<member>,...,<damage>,..."), as comma separated text.
pub struct BattleLog {
  pub kind: &'static str,
  pub event_id: Option<i32>,
  pub quest_id: Option<i32>,
  pub party_no: Option<i32>,
  pub room_no: Option<i32>,
  pub log: String,
}

/// Saves a battle log and drops the player's older ones of the same kind.
pub async fn save_battle_log(
  client: &deadpool_postgres::Client,
  user_id: crate::user::id::UserId,
  log: &BattleLog,
) -> anyhow::Result<()> {
  #[rustfmt::skip]
  client.execute(/* language=postgresql */ r#"
    insert into user_battle_logs (user_id, kind, event_id, quest_id, party_no, room_no, log)
    values ($1, $2, $3, $4, $5, $6, $7)
  "#, &[&user_id, &log.kind, &log.event_id, &log.quest_id, &log.party_no, &log.room_no, &log.log])
    .await.context("failed to save battle log")?;
  #[rustfmt::skip]
  client.execute(/* language=postgresql */ r#"
    delete from user_battle_logs
    where user_id = $1 and kind = $2
      and id not in (select id from user_battle_logs where user_id = $1 and kind = $2 order by id desc limit $3)
  "#, &[&user_id, &log.kind, &BATTLE_LOGS_KEPT]).await.context("failed to prune battle logs")?;
  let actions = log.log.matches(",w").count();
  info!(kind = log.kind, event_id = ?log.event_id, quest_id = ?log.quest_id, length = log.log.len(), actions, "battle log saved");
  Ok(())
}

// See [Wonder_Api_MarathonSingleResultRequest_Fields]
#[derive(Debug, Deserialize)]
pub struct MarathonSingleResultRequest {
  pub quest_id: i32,
  #[serde(rename = "party_no")]
  pub party_id: i32,
  pub clearquestmission: Vec<i32>,
  pub win: i32,
  pub wave: i32,
  pub memcheckcount: i32,
  pub event_id: i32,
}

// See [Wonder_Api_MarathonSingleResultResponseDto_Fields]
#[derive(Debug, Serialize)]
pub struct MarathonSingleResultResponse {
  pub exp: i32,
  pub lvup: i32,
  pub money: i32,
  pub love: Vec<BattleCharacterLove>,
  pub member_exp: Vec<BattleMemberExp>,
  pub reward: Vec<BattleReward>,
}

impl CallCustom for MarathonSingleResultResponse {}

pub async fn marathon_single_result(
  state: Arc<AppState>,
  session: Arc<Session>,
  Params(params): Params<MarathonSingleResultRequest>,
) -> impl IntoHandlerResponse {
  let mut client = state.pool.get().await.context("failed to get database connection")?;
  let ratio = BOSS_TICKET_RATIO.lock().unwrap().remove(&session.user_id).unwrap_or(1);
  // Defeats count for the event's boss missions and the boss list, and give the boss's drops
  let mut reward = Vec::new();
  let mut remote = Vec::new();
  if params.win != 0 {
    let transaction = client.transaction().await.context("failed to start transaction")?;
    crate::api::quest::progress::record_quest(&transaction, session.user_id, params.quest_id, 1, [false; 3]).await?;
    let (is_rare, items) = boss_drop(BOSS_SINGLE_MASTER, params.quest_id, ratio);
    let mut wallet = Wallet::load(&transaction, session.user_id).await?;
    remote.extend(crate::user::grant::grant_items(&transaction, session.user_id, &mut wallet, &items).await?);
    wallet.save(&transaction, session.user_id).await?;
    remote.extend(wallet.to_remote_data());
    transaction.commit().await.context("failed to commit transaction")?;
    reward = items
      .iter()
      .map(|&(itemtype, itemid, itemnum)| BattleReward { itemtype, itemid, itemnum, is_rare })
      .collect();
    info!(quest_id = params.quest_id, event_id = params.event_id, ratio, ?items, "event boss defeated");
  }
  let party = crate::api::battle::fetch_battle_party(&client, session.user_id, params.party_id as i64).await?;

  // Boss stages have no affinity reward in the masters
  let (member_exp, love) = make_battle_member_exp_and_character_love(&party, &client, &session, 0).await?;
  let mut response = CallResponse::new_success(Box::new(BattleResultResponse {
    limit: 0,
    exp: 5,
    lvup: 0,
    // Eris are not stored for event bosses (no amount in the masters), don't show any
    money: 0,
    storyunlock: vec![],
    love,
    member_exp,
    mission: params.clearquestmission,
    reward,
    clearreward: vec![],
    auto_progression_result: AutoProgressionResultResponse {
      auto_count: 0,
      is_continue: false,
      stop_reason: 0,
      stamina_all: 0,
      reward_all: vec![],
      clearreward_all: vec![],
    },
    firstclear: true,
  }));
  response.remote.extend(remote);
  Ok(Unsigned(response))
}

/// Ticket multiplier each player chose at the last event boss start.
static BOSS_TICKET_RATIO: std::sync::LazyLock<std::sync::Mutex<HashMap<crate::user::id::UserId, i32>>> =
  std::sync::LazyLock::new(Default::default);

/// Drops of an event boss win. Its wave (`battle_wave`) chooses normal or rare by weight; the
/// packs of that wave are `wave_id * 100 + n`, normal below 50 and rare from 50, one at random.
/// The multiplier of tickets spent multiplies the amounts. [master] has the boss stages.
pub(crate) fn boss_drop(master: &str, quest_id: i32, ratio: i32) -> (bool, Vec<(i32, i64, i32)>) {
  use rand::Rng;
  let masters = get_master_manager();
  let int = |row: &serde_json::Value, key: &str| row[key].as_str().and_then(|value| value.parse::<i64>().ok()).unwrap_or(0);
  let Some(wave_id) = masters
    .get_master(master)
    .iter()
    .find(|row| int(row, "id") == quest_id as i64)
    .map(|row| int(row, "wave_id1"))
  else {
    return (false, vec![]);
  };
  let Some(wave) = masters.get_master("battle_wave").iter().find(|row| int(row, "wave_id") == wave_id) else {
    return (false, vec![]);
  };
  let (normal, rare) = (int(wave, "weight_normal").max(0), int(wave, "weight_rare").max(0));
  let mut rng = rand::rng();
  let is_rare = normal + rare > 0 && rng.random_range(0..normal + rare) >= normal;
  let suffixes = if is_rare { 50..100 } else { 0..50 };
  let packs = suffixes
    .map(|n| wave_id * 100 + n)
    .filter(|id| crate::api::exchange::get_pack(&id.to_string()).is_some())
    .collect::<Vec<_>>();
  if packs.is_empty() {
    return (is_rare, vec![]);
  }
  let pack = packs[rng.random_range(0..packs.len())];
  // The same item can be the main item and a bonus: shown once, added up
  let mut items: Vec<(i32, i64, i32)> = Vec::new();
  for (item_type, item_id, num) in crate::api::quest::finish::pack_items(pack) {
    match items.iter_mut().find(|item| item.0 == item_type && item.1 == item_id) {
      Some(item) => item.2 += num * ratio,
      None => items.push((item_type, item_id, num * ratio)),
    }
  }
  (is_rare, items)
}
