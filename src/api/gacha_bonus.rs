//! Gift packs of a Recruit press ("set items"): the `bonus_id` of the pressed `gacha_item` button
//! names a row of `gacha_bonus`:
//! - `bonus_type` 1: a fixed pack, `bonus_type_id` being its id in `pack` (e.g. 27001 = 5 stamina
//!   items with every 10x of the banner).
//! - `bonus_type` 2: one pack drawn from `gacha.bonus_rates` of the banner (imported from the
//!   `bonusrate` of the original rates screen), weighted by its probability.
//!
//! Buttons without `bonus_id` give nothing extra, as in the original game.

use anyhow::Context;
use rand::Rng;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::Value;
use tracing::{info, warn};

use crate::api::RemoteData;
use crate::api::exchange::{get_pack, pack_contents};
use crate::api::gacha::{BonusInfo, BonusItem, GachaRateBonusItem, RandomBonus, RandomBonusItem};
use crate::api::master_all::get_master_manager;
use crate::user::id::UserId;
use crate::user::wallet::Wallet;

pub const BONUS_FIXED: i32 = 1;
pub const BONUS_RANDOM: i32 = 2;

fn int(row: &Value, key: &str) -> i64 {
  row[key].as_str().and_then(|value| value.parse().ok()).unwrap_or(0)
}

/// `gacha_bonus` row of a button: None without `bonus_id`, Some(None) when the id is not in the
/// master (2 buttons of banner 420077).
fn bonus_row(button: &Value) -> Option<Option<(i32, i64)>> {
  let bonus_id = int(button, "bonus_id");
  if bonus_id == 0 {
    return None;
  }
  let id = bonus_id.to_string();
  Some(
    get_master_manager()
      .get_master("gacha_bonus")
      .iter()
      .find(|row| row["id"].as_str() == Some(id.as_str()))
      .map(|row| (int(row, "bonus_type") as i32, int(row, "bonus_type_id"))),
  )
}

/// (bonus_type, bonus_type_id) of a `gacha_item` button, when it has a gift.
pub fn button_bonus(button: &Value) -> Option<(i32, i64)> {
  match bonus_row(button)? {
    Some(bonus) => Some(bonus),
    None => {
      warn!(bonus_id = int(button, "bonus_id"), "gacha_item bonus_id not in gacha_bonus, no gift");
      None
    }
  }
}

/// The button of the banner with a random gift (`bonus_type` 2), if any.
fn random_bonus_button(gacha_id: i32) -> Option<&'static Value> {
  let id = gacha_id.to_string();
  get_master_manager()
    .get_master("gacha_item")
    .iter()
    .filter(|row| row["gacha_id"].as_str() == Some(id.as_str()))
    .find(|row| matches!(bonus_row(row), Some(Some((BONUS_RANDOM, _)))))
}

/// `gacha.bonus_rates` of the banner: (pack id, probability), sorted by pack.
pub async fn load_bonus_rates(client: &impl tokio_postgres::GenericClient, gacha_id: i32) -> anyhow::Result<Vec<(i64, Decimal)>> {
  #[rustfmt::skip]
  let rows = client.query(/* language=postgresql */ r#"
    select pack_id, probability from gacha.bonus_rates
    where gacha_id = $1 and probability > 0
    order by pack_id
  "#, &[&(gacha_id as i64)]).await.context("failed to read gacha bonus rates")?;
  Ok(
    rows
      .iter()
      .map(|row| (row.get::<_, i64>(0), row.get::<_, Decimal>(1)))
      .filter(|(pack_id, _)| {
        let known = get_pack(&pack_id.to_string()).is_some();
        if !known {
          warn!(gacha_id, pack_id, "gacha bonus rate references unknown pack, skipping");
        }
        known
      })
      .collect(),
  )
}

/// Thousandths of a percent of each pack over the table's total (adds up to 100 %).
fn rate_shares(rates: &[(i64, Decimal)]) -> Vec<(i64, i32)> {
  let total: Decimal = rates.iter().map(|(_, probability)| *probability).sum();
  if total <= Decimal::ZERO {
    return vec![];
  }
  let mut shares = rates
    .iter()
    .map(|(pack_id, probability)| {
      let share = (*probability * Decimal::from(100_000) / total).floor().to_i32().unwrap_or(0);
      (*pack_id, share)
    })
    .collect::<Vec<_>>();
  // The rounding remainder goes to the most likely pack
  let left = 100_000 - shares.iter().map(|(_, share)| share).sum::<i32>();
  if let Some(top) = shares.iter_mut().max_by_key(|(_, share)| *share) {
    top.1 += left;
  }
  shares
}

/// The "set items" part of the rates screen: what a random-gift press can give, and every how
/// many draws (the draw count of that button). Empty when the banner has no random gift.
pub async fn rates_screen(client: &tokio_postgres::Client, gacha_id: i32) -> anyhow::Result<(i32, Vec<GachaRateBonusItem>)> {
  let Some(button) = random_bonus_button(gacha_id) else {
    return Ok((10, vec![]));
  };
  let draw_count = int(button, "drawcount").max(1) as i32;
  let rates = load_bonus_rates(client, gacha_id).await?;
  let items = rate_shares(&rates)
    .into_iter()
    .map(|(pack_id, rate)| GachaRateBonusItem { pack_id, rate })
    .collect();
  Ok((draw_count, items))
}

/// `random_bonus` of the Recruit list for banners with a random gift.
pub async fn info_random_bonus(client: &tokio_postgres::Client, gacha_id: i32) -> anyhow::Result<Option<RandomBonus>> {
  let Some(button) = random_bonus_button(gacha_id) else {
    return Ok(None);
  };
  let rates = load_bonus_rates(client, gacha_id).await?;
  if rates.is_empty() {
    return Ok(None);
  }
  Ok(Some(RandomBonus {
    gacha_item_id: int(button, "id") as i32,
    items: rate_shares(&rates)
      .into_iter()
      .map(|(pack_id, rate)| RandomBonusItem { pack_id, rate })
      .collect(),
  }))
}

/// Picks one pack by weight.
fn draw_pack(rates: &[(i64, Decimal)], rng: &mut impl Rng) -> Option<i64> {
  let total: Decimal = rates.iter().map(|(_, probability)| *probability).sum();
  let total = (total * Decimal::from(1000)).to_i64()?;
  if total <= 0 {
    return None;
  }
  let mut roll = rng.random_range(0..total);
  for (pack_id, probability) in rates {
    let weight = (*probability * Decimal::from(1000)).to_i64().unwrap_or(0);
    if roll < weight {
      return Some(*pack_id);
    }
    roll -= weight;
  }
  rates.last().map(|(pack_id, _)| *pack_id)
}

/// The gift of the pressed button: chosen, given (inside the draw's transaction, after the
/// payment) and returned as the `bonus_info` of the result with its remote data.
pub async fn give_bonus(
  transaction: &deadpool_postgres::Transaction<'_>,
  user_id: UserId,
  gacha_id: i32,
  button: Option<&Value>,
) -> anyhow::Result<(Option<BonusInfo>, Vec<RemoteData>)> {
  let Some((bonus_type, bonus_type_id)) = button.and_then(button_bonus) else {
    return Ok((None, vec![]));
  };
  let (pack_id, rare) = match bonus_type {
    BONUS_FIXED => (bonus_type_id, 0),
    BONUS_RANDOM => {
      let rates = load_bonus_rates(&**transaction, gacha_id).await?;
      let Some(pack_id) = draw_pack(&rates, &mut rand::rng()) else {
        warn!(gacha_id, "random gacha gift without rows in gacha.bonus_rates, no gift");
        return Ok((None, vec![]));
      };
      // Assumed: rare = 1 for the least likely pack of the table (the client's use is unknown)
      let lowest = rates.iter().map(|(_, probability)| *probability).min();
      let highest = rates.iter().map(|(_, probability)| *probability).max();
      let chosen = rates.iter().find(|(id, _)| *id == pack_id).map(|(_, probability)| *probability);
      let rare = i32::from(lowest != highest && chosen == lowest);
      (pack_id, rare)
    }
    other => {
      warn!(gacha_id, bonus_type = other, bonus_type_id, "unknown gacha bonus type, no gift");
      return Ok((None, vec![]));
    }
  };
  let Some(pack) = get_pack(&pack_id.to_string()) else {
    warn!(gacha_id, pack_id, "gacha gift pack not in the master, no gift");
    return Ok((None, vec![]));
  };
  let items = pack_contents(pack);

  let mut wallet = Wallet::load(transaction, user_id).await?;
  let mut remote = crate::user::grant::grant_items(transaction, user_id, &mut wallet, &items).await?;
  wallet.save(transaction, user_id).await?;
  remote.extend(wallet.to_remote_data());
  info!(gacha_id, bonus_type, pack_id, ?items, "gacha gift given");

  Ok((
    Some(BonusInfo {
      items: items
        .into_iter()
        .map(|(item_type, item_id, item_num)| BonusItem { item_type, item_id, item_num })
        .collect(),
      rare,
      bonus_type,
      bonus_animation: String::new(),
    }),
    remote,
  ))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn shares_add_up_to_100_percent() {
    let rates = vec![(1, Decimal::new(33_333, 3)), (2, Decimal::new(33_333, 3)), (3, Decimal::new(33_334, 3))];
    let shares = rate_shares(&rates);
    assert_eq!(shares.iter().map(|(_, share)| share).sum::<i32>(), 100_000);
    // Rows that do not add up to 100 are shown as proportions
    let shares = rate_shares(&[(1, Decimal::from(1)), (2, Decimal::from(3))]);
    assert_eq!(shares, vec![(1, 25_000), (2, 75_000)]);
  }

  #[test]
  fn draws_only_listed_packs() {
    let rates = vec![(10, Decimal::from(90)), (20, Decimal::from(10))];
    let mut rng = rand::rng();
    let mut counts = std::collections::HashMap::new();
    for _ in 0..10_000 {
      *counts.entry(draw_pack(&rates, &mut rng).unwrap()).or_insert(0) += 1;
    }
    assert_eq!(counts.len(), 2);
    assert!(counts[&10] > counts[&20] * 5);
    assert_eq!(draw_pack(&[], &mut rng), None);
  }
}
