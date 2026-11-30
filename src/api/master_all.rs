use base64::prelude::BASE64_STANDARD;
use base64::Engine;
use flate2::bufread::GzEncoder;
use flate2::Compression;
use futures::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::env;
use std::io::{BufReader, Read};
use std::sync::{LazyLock, OnceLock};
use std::time::Instant;
use tokio::fs::File;
use tokio::io::AsyncReadExt;
use tokio::sync::OnceCell;
use tracing::{debug, info, trace, warn};

use crate::call::CallCustom;
use crate::extractor::Params;
use crate::handler::{IntoHandlerResponse, Unsigned};

#[derive(Debug, Serialize)]
pub struct MasterAll {
  pub masterversion: String,
  pub masterarray: Vec<MasterAllItem>,
  #[serde(with = "crate::bool_as_int")]
  pub compressed: bool,
}

impl CallCustom for MasterAll {}

#[derive(Clone, Debug, Serialize)]
pub struct MasterAllItem {
  pub master_key: String,
  pub master: String,
  pub checkkey: String,
  #[serde(skip)]
  pub master_decompressed: String,
}

impl MasterAllItem {
  pub fn new(master_key: String, master: String) -> Self {
    let digest = md5::compute(&master);
    let reader = BufReader::new(master.as_bytes());
    let mut encoder = GzEncoder::new(reader, Compression::fast());

    let mut compressed = Vec::new();
    encoder.read_to_end(&mut compressed).unwrap();

    Self {
      master_key,
      master: BASE64_STANDARD.encode(compressed),
      checkkey: const_hex::encode(*digest),
      master_decompressed: master,
    }
  }
}

static MASTERS: OnceCell<HashMap<String, MasterAllItem>> = OnceCell::const_new();

async fn load_masters() -> HashMap<String, MasterAllItem> {
  let mut path = env::current_dir().unwrap();
  path.push("master");

  let mut masters_to_load = Vec::new();
  let mut read_dir = tokio::fs::read_dir(&path)
    .await
    .expect(&format!("failed to read masters directory {:?}", path));
  while let Some(master) = read_dir.next_entry().await.unwrap() {
    let is_json = master.path().extension().is_some_and(|extension| extension == "json");
    if !is_json {
      continue;
    }

    masters_to_load.push(master.path());
  }

  info!("loading {} masters concurrently...", masters_to_load.len());
  let start = std::time::Instant::now();

  // Spawn tasks for each master file
  let tasks = masters_to_load
    .into_iter()
    .map(|path| {
      tokio::spawn(async move {
        let name = path
          .with_extension("")
          .file_name()
          .unwrap()
          .to_str()
          .unwrap()
          .to_owned();

        let mut file = File::open(&path)
          .await
          .expect(&format!("failed to open master {:?}", path));
        let mut data = Vec::new();
        file.read_to_end(&mut data).await.unwrap();

        let start = std::time::Instant::now();
        let mut value =
          serde_json::from_slice::<Value>(&mut data).expect(&format!("failed to parse master {:?}", path));
        trace!("parsed master {} in {:?}", name, start.elapsed());
        patch_master(&name, &mut value).await;
        let start = std::time::Instant::now();
        let serialized = serde_json::to_string(&value).unwrap();
        trace!("serialized master {} in {:?}", name, start.elapsed());

        // Execute CPU-intensive operations in a blocking thread
        let master_key = name.clone();
        let master = tokio::task::spawn_blocking(move || MasterAllItem::new(master_key, serialized))
          .await
          .unwrap();

        debug!("loaded master {} (digest: {})", master.master_key, master.checkkey);
        master
      })
    })
    .collect::<Vec<_>>();

  // Wait for all tasks to complete
  let results = join_all(tasks).await;

  // Collect results into HashMap
  let mut masters = HashMap::new();
  for result in results {
    match result {
      Ok(master) => {
        masters.insert(master.master_key.clone(), master);
      }
      Err(e) => {
        warn!("Failed to load master: {:?}", e);
      }
    }
  }

  patch_masters_post(&mut masters).await;

  info!("loaded {} masters in {:?}", masters.len(), start.elapsed());
  masters
}

/// The events shown as running: their dates, exchange, missions and home banner are moved to now.
/// Chosen in config/events.toml; "Etiquette for This New Year's Party!" (24011) when missing.
pub fn active_event_ids() -> &'static [String] {
  static IDS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
  IDS.get_or_init(|| {
    #[derive(Deserialize)]
    struct Events {
      ids: Vec<i64>,
    }
    let result = config::Config::builder()
      .add_source(config::File::with_name("config/events").required(false))
      .build()
      .and_then(|config| config.try_deserialize::<Events>());
    let ids = match result {
      Ok(events) if !events.ids.is_empty() => events.ids,
      Ok(_) => vec![24011],
      Err(error) => {
        warn!("failed to load config/events.toml, using event 24011: {}", error);
        vec![24011]
      }
    };
    info!(?ids, "active events");
    ids.into_iter().map(|id| id.to_string()).collect()
  })
}

/// Percentage of the official power the Fame Quests ask for (`config/fame-quest.toml`, 100 = as
/// in the original game).
fn fame_quest_power_percent() -> i64 {
  #[derive(Deserialize)]
  struct FameQuest {
    required_power_percent: i64,
  }
  let result = config::Config::builder()
    .add_source(config::File::with_name("config/fame-quest").required(false))
    .build()
    .and_then(|config| config.try_deserialize::<FameQuest>());
  match result {
    Ok(config) => config.required_power_percent.clamp(0, 100),
    Err(error) => {
      warn!("failed to load config/fame-quest.toml, fame quests ask for the original power: {}", error);
      100
    }
  }
}

pub fn is_active_event(event_id: &str) -> bool {
  active_event_ids().iter().any(|id| id == event_id)
}

/// The first active event, for screens that show a single one.
pub fn main_event_id() -> i32 {
  active_event_ids().first().and_then(|id| id.parse().ok()).unwrap_or(24011)
}

async fn patch_master(name: &str, value: &mut Value) {
  let now = chrono::Utc::now();

  let start_at = now - chrono::Duration::days(1);
  let start_at_str = start_at.format("%Y/%m/%d %H:%M").to_string();

  let end_at = now + chrono::Duration::days(30);
  let end_at_str = end_at.format("%Y/%m/%d %H:%M").to_string();

  match name {
    // Used for "time remaining" and event ended errors
    "gacha" => {
      info!("patching gacha");
      trace!("end_at_str: {:?}", end_at_str);
      if let Some(array) = value.as_array_mut() {
        for item in array {
          if let Some(item) = item.as_object_mut() {
            if let Some(end_at_value) = item.get_mut("end_at") {
              *end_at_value = Value::String(end_at_str.clone());
            }
            replace_missing_gacha_movie(item);
          }
        }
      }
    }

    // Used to decide whether to show a gacha in the list
    "gacha_priority" => {
      info!("patching gacha priority");
      if let Some(array) = value.as_array_mut() {
        for item in array {
          if let Some(item) = item.as_object_mut() {
            if let Some(end_at_value) = item.get_mut("end_at") {
              *end_at_value = Value::String(end_at_str.clone());
            }
          }
        }
      }
    }
    "mission_panel_group" => {
      info!("patching mission_panel_group");
      if let Some(array) = value.as_array_mut() {
        for item in array {
          let id = item["panel_group_id"].as_str().and_then(|id| id.parse::<i32>().ok()).unwrap_or(0);
          // Closed panels keep their original dates, so the client does not show them either
          if !crate::api::panel_mission::is_open_panel(id) {
            continue;
          }
          if let Some(item) = item.as_object_mut() {
            if let Some(start_at_value) = item.get_mut("start_at") {
              *start_at_value = Value::String(start_at_str.clone());
            }
            if let Some(end_at_value) = item.get_mut("end_at") {
              *end_at_value = Value::String(end_at_str.clone());
            }
            if let Some(reward_end_at_value) = item.get_mut("reward_end_at") {
              *reward_end_at_value = Value::String(end_at_str.clone());
            }
          }
        }
      }
    }
    // The event's exchange (same id as the event): it showed a negative time left
    "exchange" => {
      info!("patching exchange");
      if let Some(array) = value.as_array_mut() {
        for item in array.iter_mut().filter_map(|item| item.as_object_mut()) {
          if item.get("exchange_id").and_then(|id| id.as_str()).is_some_and(is_active_event) {
            item.insert("start_at".to_owned(), Value::String(start_at_str.clone()));
            item.insert("end_at".to_owned(), Value::String(end_at_str.clone()));
          }
        }
      }
    }
    // Branch cards: with every stock limit period over, they showed "Occurrences 15/" with no
    // maximum and a negative "Next" time. One current period whose limit is every Branch event
    // (the 15 rows of `surprise_event`, all listed by surprise_mini_event_select).
    "surprise_event_stock_limit" => {
      info!("patching surprise_event_stock_limit");
      let events = 15;
      if let Some(array) = value.as_array_mut() {
        if let Some(mut last) = array.last().cloned() {
          if let Some(item) = last.as_object_mut() {
            item.insert("limit".to_owned(), Value::String(events.to_string()));
            item.insert("start_at".to_owned(), Value::String(start_at.format("%Y/%m/%d %H:%M:%S").to_string()));
            item.insert("end_at".to_owned(), Value::String(end_at.format("%Y/%m/%d %H:%M:%S").to_string()));
          }
          array.push(last);
        }
      }
    }
    // jq '.[]' text.json -c -C | grep -i 'new year' | grep -i 'area'
    "event_config" => {
      info!("patching event_config");
      if let Some(array) = value.as_array_mut() {
        for item in array {
          if let Some(item) = item.as_object_mut() {
            if !item.get("event_id").and_then(|id| id.as_str()).is_some_and(is_active_event) {
              continue;
            }

            if let Some(start_at_value) = item.get_mut("start_at") {
              *start_at_value = Value::String(start_at_str.clone());
            }
            if let Some(reward_start_at_value) = item.get_mut("reward_start_at") {
              *reward_start_at_value = Value::String(start_at_str.clone());
            }

            if let Some(end_at_value) = item.get_mut("end_at") {
              *end_at_value = Value::String(end_at_str.clone());
            }
            if let Some(reward_end_at_value) = item.get_mut("reward_end_at") {
              *reward_end_at_value = Value::String(end_at_str.clone());
            }
          }
        }
      }
    }
    // Home screen carousel. Every banner expired when the game shut down, so the carousel was empty.
    // Banners listed in config/home-banners.toml are made active (and the rest are left as they are).
    "banner" => {
      let home_banners = load_home_banners();
      info!("patching banner, home banners: {:?}", home_banners);
      if let Some(array) = value.as_array_mut() {
        for item in array {
          let Some(item) = item.as_object_mut() else { continue };
          let Some(id) = item.get("id").and_then(|id| id.as_str()).and_then(|id| id.parse::<i64>().ok()) else {
            continue;
          };
          // The banner of each active event goes first, then the config list
          let event_banner = item.get("destination_type").and_then(|v| v.as_str()) == Some("EVENT")
            && item.get("graphic").and_then(|v| v.as_str()).is_some_and(|g| g.starts_with("banner_event_"))
            && item.get("destination_option").and_then(|v| v.as_str()).is_some_and(is_active_event);
          let position = if event_banner {
            let event = item.get("destination_option").and_then(|v| v.as_str()).unwrap_or("");
            active_event_ids().iter().position(|id| id == event).unwrap_or(0)
          } else {
            match home_banners.iter().position(|&banner_id| banner_id == id) {
              Some(position) => active_event_ids().len() + position,
              None => continue,
            }
          };

          item.insert("start_at".to_owned(), Value::String(start_at_str.clone()));
          item.insert("end_at".to_owned(), Value::String(end_at_str.clone()));
          // Keep the order of the config file: first listed is shown first.
          item.insert("sort_order".to_owned(), Value::String((10000 - position).to_string()));
          // "day" limits the banner to N days since account creation
          item.insert("day".to_owned(), Value::String("0".to_owned()));
        }
      }
    }
    // Show hidden characters in character list
    // "character" => {
    //   info!("patching character");
    //   if let Some(array) = value.as_array_mut() {
    //     for item in array {
    //       if let Some(item) = item.as_object_mut() {
    //         if let Some(display_start_value) = item.get_mut("display_start") {
    //           *display_start_value = Value::String(start_at_str.clone());
    //         }
    //         if let Some(display_end_value) = item.get_mut("display_end") {
    //           *display_end_value = Value::String(end_at_str.clone());
    //         }
    //       }
    //     }
    //   }
    // }
    "scorechallenge" => {
      info!("patching scorechallenge");
      if let Some(array) = value.as_array_mut() {
        for item in array {
          let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
          if id != "2039" {
            continue;
          }

          if let Some(item) = item.as_object_mut() {
            if let Some(start_at_value) = item.get_mut("start_at") {
              *start_at_value = Value::String(start_at_str.clone());
            }
            if let Some(end_at_value) = item.get_mut("end_at") {
              *end_at_value = Value::String(end_at_str.clone());
            }
          }
        }
      }
    }
    // Arena EX: open the last season that was held (2011 was never held), now and for 30 days
    // Power a team needs to start a Fame Quest (the client greys out "Begin" below it)
    "fame_quest_stage" => {
      let percent = fame_quest_power_percent();
      if percent != 100 {
        info!(percent, "patching fame quest required power");
        if let Some(array) = value.as_array_mut() {
          for item in array {
            let Some(power) = item.get_mut("required_power") else { continue };
            let Some(required) = power.as_str().and_then(|text| text.parse::<i64>().ok()) else { continue };
            *power = Value::String((required * percent / 100).to_string());
          }
        }
      }
    }
    "scorechallenge_ex" => {
      info!("patching scorechallenge_ex");
      if let Some(array) = value.as_array_mut() {
        for item in array {
          if item.get("id").and_then(|v| v.as_str()) != Some("2010") {
            continue;
          }
          if let Some(item) = item.as_object_mut() {
            item.insert("start_at".to_owned(), Value::String(start_at_str.clone()));
            item.insert("end_at".to_owned(), Value::String(end_at_str.clone()));
          }
        }
      }
    }
    "equip_weapon" => {
      info!("patching equip_weapon");
      if let Some(array) = value.as_array_mut() {
        for item in array {
          if let Some(item) = item.as_object_mut() {
            if let Some(start_at_value) = item.get_mut("start_at") {
              *start_at_value = Value::String(start_at_str.clone());
            }
            if let Some(end_at_value) = item.get_mut("end_at") {
              *end_at_value = Value::String(end_at_str.clone());
            }
            if let Some(end_at_value) = item.get_mut("display_end") {
              *end_at_value = Value::String(end_at_str.clone());
            }
          }
        }
      }
    }
    "shop_item" => {
      // Items paid with real money (they have a Google Play price) make the client wait for Google Play
      // Billing, which never answers without the official store, so the Shop hangs on "Now Loading".
      // Only items bought with in-game currency or free are made available; the rest stay expired.
      info!("patching shop_item");
      if let Some(array) = value.as_array_mut() {
        for item in array {
          if let Some(item) = item.as_object_mut() {
            let real_money = item
              .get("google_yen_price")
              .and_then(|price| price.as_str())
              .is_some_and(|price| price != "0" && !price.is_empty());
            let (start_at, end_at) = if real_money {
              ("2000/1/1 0:00".to_owned(), "2000/1/2 0:00".to_owned())
            } else {
              (start_at_str.clone(), end_at_str.clone())
            };
            item.insert("start_at".to_owned(), Value::String(start_at));
            item.insert("end_at".to_owned(), Value::String(end_at));
          }
        }
      }
    }
    "battle_wave" => {
      info!("patching battle_wave");
      let mut found = false;
      if let Some(array) = value.as_array_mut() {
        for item in array {
          if let Some(item) = item.as_object_mut() {
            let wave_id = item.get("wave_id").unwrap().as_str().unwrap().parse::<i32>().unwrap();
            if wave_id == 5138911 {
              *item.get_mut("enemy_id1").unwrap() = Value::String("21000545".to_string()); // Megumin
              // *item.get_mut("enemy_id2").unwrap() = Value::String("20900545".to_string()); // Aqua
              found = true;
            }
          }
        }
      }
      assert!(found, "failed to find battle_wave to patch");
    }
    _ => {
      // let mut logged = false;
      // if let Some(array) = value.as_array_mut() {
      //   for item in array {
      //     // if let Some(item) = item.as_object_mut() {
      //     //   for (key, value) in item.iter_mut() {
      //     //     if key.contains("start") {
      //     //       continue;
      //     //     }
      //     //     if let Value::String(s) = value {
      //     //       if s.contains("2024/5/6") {
      //     //         *value = Value::String(end_at_str);
      //     //         info!("patched master {}: {}", name, key);
      //     //       }
      //     //     }
      //     //   }
      //     // }
      //
      //     if let Some(start_at_value) = item.get_mut("start_at") {
      //       if !logged {
      //         info!("patching 'start_at' generic master {}", name);
      //         logged = true;
      //       }
      //
      //       *start_at_value = Value::String(start_at_str.clone());
      //     }
      //     if let Some(start_at_value) = item.get_mut("start") {
      //       if !logged {
      //         info!("patching 'start' generic master {}", name);
      //         logged = true;
      //       }
      //     }
      //     if let Some(start_at_value) = item.get_mut("display_start") {
      //       if !logged {
      //         info!("patching 'display_start' generic master {}", name);
      //         logged = true;
      //       }
      //
      //       *start_at_value = Value::String(start_at_str.clone());
      //     }
      //
      //     if let Some(end_at_value) = item.get_mut("end_at") {
      //       if !logged {
      //         info!("patching 'end_at' generic master {}", name);
      //         logged = true;
      //       }
      //
      //       *end_at_value = Value::String(end_at_str.clone());
      //     }
      //     if let Some(end_at_value) = item.get_mut("end") {
      //       if !logged {
      //         info!("patching 'end' generic master {}", name);
      //         logged = true;
      //       }
      //
      //       *end_at_value = Value::String(end_at_str.clone());
      //     }
      //     if let Some(end_at_value) = item.get_mut("display_end") {
      //       if !logged {
      //         info!("patching 'display_end' generic master {}", name);
      //         logged = true;
      //       }
      //
      //       *end_at_value = Value::String(end_at_str.clone());
      //     }
      //   }
      // }
    }
  }
}

/// Ids of the `GachaTopMovie<id>` videos in the 4.11.6 client's Addressables catalog
/// (`bundles/4.11.6/2025012110/EN/Android/catalog_stable.json`), all with their bundles mirrored.
/// The other ~490 of the gacha master were never shipped to this client (nor to JP 5.9.0).
const GACHA_TOP_MOVIES: &[&str] = &[
  "000001", "100002", "200021", "322072", "322073", "322081", "323022", "323112", "323121", "324011", "324012",
  "324013", "324041", "410123", "410211", "410248", "410305", "410317", "410321", "410326", "410364", "410395",
  "410402", "410403", "410410", "410430", "410433", "410436", "410437", "410441", "410458", "410486", "410490",
  "410509", "410522", "410531", "410544", "410546", "410548", "410550", "410552", "410561", "410562", "410563",
  "410565", "410574", "410586", "410589", "410591", "410594", "410603", "410604", "410608", "410609", "410610",
  "410611", "410612", "410614", "410620", "410621", "410622", "410627", "410632", "410635", "410637", "410638",
  "410639", "410640", "410642", "410643", "410645", "410646", "410647", "410648", "410649", "410650", "410652",
  "410653", "410658", "410661", "410662", "410670", "410711", "420078", "500007", "500008",
];

/// Videos recovered from other sources and added to our own catalog by
/// `scripts/konofan/videos-propios.py --aplicar`, which writes `config/gacha-movies.toml`
/// (`ids = ["500001", ...]`, every GachaTopMovie id of the served catalog). Not in git.
fn recovered_gacha_movies() -> &'static [String] {
  static IDS: OnceLock<Vec<String>> = OnceLock::new();
  IDS.get_or_init(|| {
    #[derive(Deserialize)]
    struct GachaMovies {
      ids: Vec<String>,
    }
    let result = config::Config::builder()
      .add_source(config::File::with_name("config/gacha-movies").required(false))
      .build()
      .and_then(|config| config.try_deserialize::<GachaMovies>());
    match result {
      Ok(movies) => {
        info!(count = movies.ids.len(), "loaded recovered gacha movies");
        movies.ids
      }
      Err(error) => {
        debug!("no config/gacha-movies.toml, only the client's own gacha movies: {}", error);
        Vec::new()
      }
    }
  })
}

/// Generic Recruit background prefab (`GachaIntroductionImage/gacha_top_bg_999999.prefab`).
const GACHA_FALLBACK_BACKGROUND: &str = "gacha_top_bg_999999";

/// Recruit showed most banners blank: their `movie` ("GachaTopMovie<id>,gacha_cut_<id>") names a
/// video missing from the client's catalog, and the client then hides the background and plays
/// nothing. With `movie` "0" it plays no video and shows the `introduction_image` prefab instead
/// (`GachaScreen.BackgroundPlayFromSubScreen`), as the step-up banners already do.
fn replace_missing_gacha_movie(item: &mut serde_json::Map<String, Value>) {
  let Some(movie) = item.get("movie").and_then(|movie| movie.as_str()) else {
    return;
  };
  let Some(id) = movie
    .split(',')
    .next()
    .and_then(|label| label.strip_prefix("GachaTopMovie"))
  else {
    return;
  };
  if GACHA_TOP_MOVIES.contains(&id) || recovered_gacha_movies().iter().any(|recovered| recovered == id) {
    return;
  }
  item.insert("movie".to_owned(), Value::String("0".to_owned()));
  let has_image = item
    .get("introduction_image")
    .and_then(|image| image.as_str())
    .is_some_and(|image| !image.is_empty() && image != "0" && image != "-");
  if !has_image {
    item.insert(
      "introduction_image".to_owned(),
      Value::String(GACHA_FALLBACK_BACKGROUND.to_owned()),
    );
  }
}

/// IDs from the `banner` master to show in the home screen carousel, see `config/home-banners.toml`.
fn load_home_banners() -> Vec<i64> {
  #[derive(Deserialize)]
  struct HomeBanners {
    ids: Vec<i64>,
  }

  let result = config::Config::builder()
    .add_source(config::File::with_name("config/home-banners").required(false))
    .build()
    .and_then(|config| config.try_deserialize::<HomeBanners>());
  match result {
    Ok(banners) => banners.ids,
    Err(error) => {
      warn!("failed to load config/home-banners.toml, home carousel will be empty: {}", error);
      Vec::new()
    }
  }
}

async fn patch_masters_post(masters: &mut HashMap<String, MasterAllItem>) {
  let gacha_master = masters.get("gacha").expect("gacha master not found");
  let gacha_items = serde_json::from_str::<Vec<GachaMasterItem>>(&gacha_master.master_decompressed).unwrap();
  let mut gacha_priority_items = Vec::new();
  for item in gacha_items {
    gacha_priority_items.push(GachaPriorityMasterItem {
      id: item.gacha_id.clone(),
      priority: "0".to_string(),
      start_at: item.start_at.clone(),
      end_at: item.end_at.clone(),
      gacha_id: item.gacha_id,
    });
  }
  masters.insert(
    "gacha_priority".to_string(),
    MasterAllItem::new(
      "gacha_priority".to_string(),
      serde_json::to_string(&gacha_priority_items).unwrap(),
    ),
  );
  info!("generated synthetic gacha_priority");
}

#[derive(Debug, Serialize, Deserialize)]
struct GachaPriorityMasterItem {
  pub id: String,
  pub priority: String,
  pub start_at: String,
  pub end_at: String,
  pub gacha_id: String,
}

#[derive(Serialize, Deserialize)]
struct GachaMasterItem {
  pub gacha_id: String,
  pub name: String,
  pub description_text: String,
  pub enable: String,
  pub start_at: String,
  pub end_at: String,
  pub limit: String,
  pub limit_x: String,
  pub banner_url: String,
  pub movie: String,
  pub introduction_image: String,
  pub info_banner_url: String,
  pub gacha_info_url: String,
  pub other_tab_priority: String,
  pub footer_banner: String,
  pub footer_banner_order: String,
  pub limit_id: String,
  pub exchang_id: String,
  pub story: String,
  pub story_fes: String,
  pub ratio_text_pattern: String,
  pub exchang_bonus_id: String,
  pub exchang_name: String,
  pub always_display_flag: String,
  pub step_loop_count: String,
  pub result_bg: String,
  pub card_img_2: String,
  pub card_img_3: String,
  pub card_img_4: String,
  pub home_appeal_priority: String,
}

#[deprecated(note = "Use get_master_manager() instead, parsing each time manually is slow")]
pub async fn get_masters() -> &'static HashMap<String, MasterAllItem> {
  MASTERS.get_or_init(load_masters).await
}

#[deprecated(note = "Use get_master_manager() instead, parsing each time manually is slow")]
pub fn get_masters_definitely_initialized() -> &'static HashMap<String, MasterAllItem> {
  MASTERS.get().expect("masters not loaded yet")
}

#[derive(Debug, Deserialize)]
pub struct MasterAllRequest {
  #[serde(deserialize_with = "crate::serde_compat::comma_separated_string")]
  pub master_keys: Vec<String>,
}

pub async fn master_all(Params(params): Params<MasterAllRequest>) -> impl IntoHandlerResponse {
  debug!(params = ?params.master_keys, "loading masters");
  let masters = get_masters().await;
  let masters = params
    .master_keys
    .iter()
    .map(|key| masters.get(key).expect(&format!("master {:?} not found", key)))
    .cloned()
    .collect::<Vec<_>>();
  Unsigned(MasterAll {
    masterversion: "202408050001".to_owned(),
    masterarray: masters,
    compressed: true,
  })
}

pub struct MasterManager {
  masters: HashMap<String, Vec<Value>>,
}

impl MasterManager {
  pub fn new(opaque_masters: &HashMap<String, MasterAllItem>) -> Self {
    // Large and not needed on server side
    let blacklist = ["pack", "assetname", "text", "voice", "navi"];

    let start = Instant::now();
    let mut masters = HashMap::new();
    for (key, item) in opaque_masters.iter() {
      if blacklist.contains(&key.as_str()) {
        continue;
      }

      let value = serde_json::from_str::<Vec<Value>>(&item.master_decompressed).unwrap();
      masters.insert(key.clone(), value);
    }
    info!("MasterManager initialized in {:?}", start.elapsed());

    Self { masters }
  }

  pub fn get_master(&self, key: &str) -> &Vec<Value> {
    self.masters.get(key).expect(&format!("master {:?} not found", key))
  }
}

pub static MASTER_MANAGER: OnceLock<MasterManager> = OnceLock::new();

pub fn get_master_manager() -> &'static MasterManager {
  MASTER_MANAGER.get().expect("master manager not initialized yet")
}

#[cfg(test)]
mod tests {
  use serde_json::{Value, json};

  use super::replace_missing_gacha_movie;

  fn patched(movie: &str, introduction_image: &str) -> (String, String) {
    let mut item = json!({ "movie": movie, "introduction_image": introduction_image });
    replace_missing_gacha_movie(item.as_object_mut().unwrap());
    let field = |key: &str| item[key].as_str().unwrap().to_owned();
    (field("movie"), field("introduction_image"))
  }

  #[test]
  fn missing_movie_falls_back_to_background() {
    assert_eq!(
      patched("GachaTopMovie500001,gacha_cut_500001", "0"),
      ("0".to_owned(), "gacha_top_bg_999999".to_owned())
    );
  }

  #[test]
  fn shipped_movie_is_kept() {
    assert_eq!(
      patched("GachaTopMovie500007,gacha_cut_500007", "0"),
      ("GachaTopMovie500007,gacha_cut_500007".to_owned(), "0".to_owned())
    );
  }

  #[test]
  fn step_up_banner_is_kept() {
    assert_eq!(patched("0", "step_image"), ("0".to_owned(), "step_image".to_owned()));
  }

  #[test]
  fn every_banner_ends_with_a_shipped_movie_or_a_background() {
    let master: Vec<Value> = serde_json::from_slice(&std::fs::read("master/gacha.json").unwrap()).unwrap();
    let mut fallbacks = 0;
    for mut item in master {
      let item = item.as_object_mut().unwrap();
      replace_missing_gacha_movie(item);
      if item["movie"] == "0" {
        assert_ne!(item["introduction_image"], "0", "{:?}", item["gacha_id"]);
        fallbacks += 1;
      }
    }
    // 797 banners whose video is missing plus the 29 step-ups that never had one; 121 keep theirs
    assert_eq!(fallbacks, 826);
  }
}
