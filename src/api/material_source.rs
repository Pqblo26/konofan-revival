//! "Where to get it" for a material: the quests that drop it and the exchanges that give it.
//! Shared by the blacksmith (`blacksmithquestlist`) and the item details (`huntingquest_list_by_item`).
//!
//! Only what the player can actually play now is listed: unlocked main quest stages, unlocked
//! free quest stages of the areas open today, stages of the running events, and the open
//! exchanges. Crowns, status and today's attempts come from `user_quest_progress`.

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::api::exchange::{get_pack, pack_contents};
use crate::api::master_all::{get_master_manager, is_active_event};
use crate::api::quest::progress::{area_daily_count, in_date_window, open_today, quest_status, stage_unlocked, ProgressMap};
use crate::api::quest::stage::{stages_of_kind, StageInfo, StageKind};

/// One stage that drops the material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageSource {
  pub quest_id: i32,
  pub tasks: [i32; 3],
  /// Attempts used today (the stage's own for main quests, the area's for limited free quests)
  pub limit: i32,
  /// 0 new, 1 played, 2 cleared, 3 cleared with every crown
  pub status: i32,
}

#[derive(Debug, Default)]
pub struct MaterialSources {
  pub main: Vec<StageSource>,
  pub hunting: Vec<StageSource>,
  pub event: Vec<StageSource>,
  pub exchanges: Vec<i32>,
}

fn int(row: &Value, key: &str) -> i32 {
  row[key].as_str().and_then(|value| value.parse().ok()).unwrap_or(0)
}

/// `item_type` None matches any type with that id (the blacksmith only sends the id).
fn drops(stage: &StageInfo, item_type: Option<i32>, item_id: i64) -> bool {
  stage
    .rewards
    .iter()
    .any(|reward| reward.item_id == item_id && item_type.is_none_or(|item_type| reward.item_type == item_type))
}

fn source(stage: &StageInfo, progress: &ProgressMap, limit: i32) -> StageSource {
  let entry = progress.get(&stage.id);
  let tasks = entry.map(|entry| entry.tasks).unwrap_or_default();
  StageSource {
    quest_id: stage.id,
    tasks: tasks.map(|task| task as i32),
    limit,
    status: quest_status(entry),
  }
}

/// Free quest areas open right now (date window and day of the week).
fn hunting_area_open(area_id: i32, now: DateTime<Utc>) -> bool {
  get_master_manager()
    .get_master("huntingquest_area")
    .iter()
    .find(|area| int(area, "area_id") == area_id)
    .is_some_and(|area| {
      in_date_window(
        area["unlock_date_start"].as_str().unwrap_or("0"),
        area["unlock_date_end"].as_str().unwrap_or("0"),
        now,
      ) && open_today(area, now)
    })
}

/// Event of each event quest stage (the stage list has no event column in [StageInfo]).
fn event_of_stage(stage_id: i32) -> Option<i32> {
  get_master_manager()
    .get_master("event_quest_stage")
    .iter()
    .find(|row| int(row, "id") == stage_id)
    .map(|row| int(row, "event_id"))
}

/// Open exchanges (`exchange` master, events moved to now by master_all) that give the item.
fn exchanges_giving(item_type: Option<i32>, item_id: i64, now: DateTime<Utc>) -> Vec<i32> {
  let masters = get_master_manager();
  let open = masters
    .get_master("exchange")
    .iter()
    .filter(|row| row["enable"].as_str() != Some("0"))
    .filter(|row| {
      let id = row["exchange_id"].as_str().unwrap_or("0");
      is_active_event(id)
        || in_date_window(
          row["start_at"].as_str().unwrap_or("0"),
          row["end_at"].as_str().unwrap_or("0"),
          now,
        )
    })
    .map(|row| int(row, "exchange_id"))
    .collect::<Vec<_>>();

  let mut ids = masters
    .get_master("exchange_item")
    .iter()
    .filter(|row| row["enable"].as_str() != Some("0"))
    .filter(|row| open.contains(&int(row, "exchange_id")))
    .filter(|row| {
      row["pack_id"].as_str().and_then(get_pack).is_some_and(|pack| {
        pack_contents(pack)
          .iter()
          .any(|&(kind, id, _)| id == item_id && item_type.is_none_or(|item_type| kind == item_type))
      })
    })
    .map(|row| int(row, "exchange_id"))
    .collect::<Vec<_>>();
  ids.sort_unstable();
  ids.dedup();
  ids
}

pub fn find(progress: &ProgressMap, item_type: Option<i32>, item_id: i64, now: DateTime<Utc>) -> MaterialSources {
  let main = stages_of_kind(StageKind::Main)
    .into_iter()
    .filter(|stage| drops(stage, item_type, item_id) && stage_unlocked(stage, progress, now))
    .map(|stage| source(stage, progress, progress.get(&stage.id).map(|entry| entry.daily_count).unwrap_or(0)))
    .collect();

  let hunting = stages_of_kind(StageKind::Hunting)
    .into_iter()
    .filter(|stage| {
      drops(stage, item_type, item_id) && stage_unlocked(stage, progress, now) && hunting_area_open(stage.area_id, now)
    })
    .map(|stage| source(stage, progress, area_daily_count(progress, StageKind::Hunting, stage.area_id)))
    .collect();

  let event = stages_of_kind(StageKind::Event)
    .into_iter()
    .filter(|stage| drops(stage, item_type, item_id) && stage_unlocked(stage, progress, now))
    .filter(|stage| event_of_stage(stage.id).is_some_and(|event_id| is_active_event(&event_id.to_string())))
    .map(|stage| source(stage, progress, progress.get(&stage.id).map(|entry| entry.daily_count).unwrap_or(0)))
    .collect();

  MaterialSources {
    main,
    hunting,
    event,
    exchanges: exchanges_giving(item_type, item_id, now),
  }
}

/// A Fame Quest stage that drops the material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FameSource {
  pub stage_id: i32,
  /// The stage's area is open and the account's Fame Rank reaches it
  pub is_challengeable: bool,
}

/// The other places of "where to get it": Jobs, Battle Arena, Arena EX, the open dungeon and
/// Fame Quests. Event box gachas are not served, so they are never listed.
#[derive(Debug, Default)]
pub struct OtherSources {
  pub expedition: bool,
  pub scorechallenge: bool,
  pub scorechallenge_ex: bool,
  pub dungeon_area_ids: Vec<i32>,
  pub dungeon_unlocked_area_ids: Vec<i32>,
  pub dungeon_challenging_area_id: i32,
  pub fame: Vec<FameSource>,
}

/// Dungeon state of the player: open dungeon, clear rank by area, area in progress (0 = none).
pub type DungeonProgress = (i32, std::collections::HashMap<i32, i32>, i32);

fn pack_gives(pack_id: &str, item_type: Option<i32>, item_id: i64) -> bool {
  get_pack(pack_id).is_some_and(|pack| {
    pack_contents(pack)
      .iter()
      .any(|&(kind, id, _)| id == item_id && item_type.is_none_or(|item_type| kind == item_type))
  })
}

fn row_gives(row: &Value, type_key: &str, id_key: &str, item_type: Option<i32>, item_id: i64) -> bool {
  let kind = int(row, type_key);
  kind != 0
    && row[id_key].as_str().and_then(|value| value.parse::<i64>().ok()) == Some(item_id)
    && item_type.is_none_or(|item_type| kind == item_type)
}

/// Jobs roll their `lv1` drops (see expedition.rs).
fn expedition_gives(item_type: Option<i32>, item_id: i64) -> bool {
  let masters = get_master_manager();
  let enabled = masters
    .get_master("expedition")
    .iter()
    .filter(|row| row["enable"].as_str() == Some("1"))
    .map(|row| int(row, "expedition_id"))
    .collect::<Vec<_>>();
  masters.get_master("expedition_drop").iter().any(|row| {
    enabled.contains(&int(row, "expedition_id"))
      && int(row, "lv1_weight") > 0
      && row_gives(row, "lv1_item_type", "lv1_item_id", item_type, item_id)
  })
}

/// The arena shown now: its stage packs (Arena Medals) and its score milestones.
fn arena_gives(item_type: Option<i32>, item_id: i64, now: DateTime<Utc>) -> bool {
  let arena = crate::api::battle_arena::current_score_challenge(now);
  if arena == 0 {
    return false;
  }
  let masters = get_master_manager();
  let stage_packs = masters
    .get_master("scorechallenge_stage")
    .iter()
    .filter(|row| int(row, "scorechallenge_id") == arena)
    .filter_map(|row| row["pack_id"].as_str());
  let milestone_packs = masters
    .get_master("scorechallenge_reward_achievement")
    .iter()
    .filter(|row| int(row, "scorechallenge_id") == arena)
    .filter_map(|row| row["pack_id"].as_str());
  stage_packs.chain(milestone_packs).any(|pack| pack_gives(pack, item_type, item_id))
}

/// The open Arena EX season: the battle packs of its score ranks and its milestones.
fn arena_ex_gives(item_type: Option<i32>, item_id: i64) -> bool {
  let Some((season, score_type)) = crate::api::battle_arena_ex::current_season() else {
    return false;
  };
  let masters = get_master_manager();
  let score_ids = masters
    .get_master("scorechallenge_ex_score")
    .iter()
    .filter(|row| int(row, "score_type_id") as i64 == score_type)
    .map(|row| int(row, "score_id"))
    .collect::<Vec<_>>();
  let battle_packs = masters
    .get_master("scorechallenge_ex_score_reward")
    .iter()
    .filter(|row| score_ids.contains(&int(row, "score_id")))
    .filter_map(|row| row["pack_id"].as_str());
  let milestone_packs = masters
    .get_master("scorechallenge_ex_reward_achievement")
    .iter()
    .filter(|row| int(row, "scorechallenge_ex_id") == season)
    .filter_map(|row| row["pack_id"].as_str());
  battle_packs.chain(milestone_packs).any(|pack| pack_gives(pack, item_type, item_id))
}

/// Areas of the open dungeon whose floors or clear rank packs give the item.
fn dungeon_areas_giving(item_type: Option<i32>, item_id: i64, dungeon_id: i32) -> Vec<Value> {
  let masters = get_master_manager();
  let stage_rewards = masters.get_master("dungeon_stage_item_reward");
  let stages = masters.get_master("dungeon_stage");
  let clear_ranks = masters.get_master("dungeon_clear_rank");
  masters
    .get_master("dungeon_area")
    .iter()
    .filter(|area| int(area, "dungeon_id") == dungeon_id)
    .filter(|area| {
      let area_id = int(area, "id");
      let from_floors = stages.iter().filter(|stage| int(stage, "area_id") == area_id).any(|stage| {
        let stage_id = int(stage, "id");
        stage_rewards
          .iter()
          .find(|reward| int(reward, "id") == stage_id)
          .is_some_and(|reward| {
            (1..=7).any(|n| row_gives(reward, &format!("item_type{n}"), &format!("item_id{n}"), item_type, item_id))
          })
      });
      let from_clear_rank = clear_ranks
        .iter()
        .filter(|row| row["clear_rank_group"].as_str() == area["clear_rank_group"].as_str())
        .filter_map(|row| row["pack_id"].as_str())
        .any(|pack| pack_gives(pack, item_type, item_id));
      from_floors || from_clear_rank
    })
    .cloned()
    .collect()
}

/// Fame Quest stages that drop the item, challengeable when their area is open and the Fame Rank
/// reaches the area's rank.
fn fame_stages_giving(progress: &ProgressMap, item_type: Option<i32>, item_id: i64, now: DateTime<Utc>) -> Vec<FameSource> {
  let fame_rank = crate::api::fame::fame_rank_from_progress(progress, now);
  let areas = get_master_manager().get_master("fame_quest_area");
  stages_of_kind(StageKind::Fame)
    .into_iter()
    .filter(|stage| drops(stage, item_type, item_id))
    .map(|stage| {
      let open = areas.iter().find(|area| int(area, "id") == stage.area_id).is_some_and(|area| {
        int(area, "quest_rank_id") <= fame_rank
          && in_date_window(
            area["unlock_date"].as_str().unwrap_or("0"),
            area["unlock_date_end"].as_str().unwrap_or("0"),
            now,
          )
      });
      FameSource {
        stage_id: stage.id,
        is_challengeable: open,
      }
    })
    .collect()
}

pub fn find_other(
  progress: &ProgressMap,
  dungeon: &DungeonProgress,
  item_type: Option<i32>,
  item_id: i64,
  now: DateTime<Utc>,
) -> OtherSources {
  let (dungeon_id, clears, challenging) = dungeon;
  let areas = dungeon_areas_giving(item_type, item_id, *dungeon_id);
  let area_ids = areas.iter().map(|area| int(area, "id")).collect::<Vec<_>>();
  let unlocked = areas
    .iter()
    .filter(|area| {
      let unlock_id = int(area, "unlock_id");
      unlock_id == 0 || clears.contains_key(&unlock_id)
    })
    .map(|area| int(area, "id"))
    .collect();

  OtherSources {
    expedition: expedition_gives(item_type, item_id),
    scorechallenge: arena_gives(item_type, item_id, now),
    scorechallenge_ex: arena_ex_gives(item_type, item_id),
    dungeon_challenging_area_id: if area_ids.contains(challenging) { *challenging } else { 0 },
    dungeon_area_ids: area_ids,
    dungeon_unlocked_area_ids: unlocked,
    fame: fame_stages_giving(progress, item_type, item_id, now),
  }
}
