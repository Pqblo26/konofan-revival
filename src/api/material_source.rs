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
