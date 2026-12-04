use std::env;
use std::process::ExitCode;

use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store};

wasmtime::component::bindgen!({
  world: "pricing",
  path: "../wit/pricing.wit",
});

fn run(component_path: &str) -> wasmtime::Result<()> {
  let mut config = Config::new();
  config.wasm_component_model(true);
  let engine = Engine::new(&config)?;
  let component = Component::from_file(&engine, component_path)?;
  let linker: Linker<()> = Linker::new(&engine);
  let mut store = Store::new(&engine, ());
  let bindings = Pricing::instantiate(&mut store, &component, &linker)?;

  // 1. Enum -> f64
  assert_eq!(bindings.call_tier_discount_percent(&mut store, CustomerTier::Standard)?, 0.0);
  assert_eq!(bindings.call_tier_discount_percent(&mut store, CustomerTier::Pro)?, 10.0);
  assert_eq!(bindings.call_tier_discount_percent(&mut store, CustomerTier::Enterprise)?, 20.0);

  // 2. Valid order with coupon & multiple line items
  let valid_order = OrderInput {
    coupon: Some("SAVE10".to_owned()),
    items: vec![
      LineItem {
        quantity: 2.0,
        sku: "widget-a".to_owned(),
        unit_price_cents: 1500.0,
      },
      LineItem {
        quantity: 1.0,
        sku: "widget-b".to_owned(),
        unit_price_cents: 2000.0,
      },
    ],
    order_id: "ord-100".to_owned(),
    tier: CustomerTier::Pro,
  };
  let quote = bindings
    .call_evaluate_quote(&mut store, &valid_order)?
    .expect("valid order should produce Quote");
  assert_eq!(quote.order_id, "ord-100");
  assert_eq!(quote.line_count, 2.0);
  assert_eq!(quote.subtotal_cents, 5000.0);
  assert_eq!(quote.discount_cents, 1000.0);
  assert_eq!(quote.total_cents, 4000.0);
  assert_eq!(quote.applied_coupon.as_deref(), Some("SAVE10"));

  let summary = bindings.call_format_quote_summary(&mut store, &quote)?;
  assert_eq!(summary, "ord-100 items=2 total=4000c saved=1000c coupon=SAVE10");
  println!("OK quote: {summary}");

  // 3. Valid order without coupon (Option::None)
  let no_coupon_order = OrderInput {
    coupon: None,
    items: vec![LineItem {
      quantity: 3.0,
      sku: "bolt-m4".to_owned(),
      unit_price_cents: 100.0,
    }],
    order_id: "ord-101".to_owned(),
    tier: CustomerTier::Standard,
  };
  let plain_quote = bindings
    .call_evaluate_quote(&mut store, &no_coupon_order)?
    .expect("order without coupon should succeed");
  assert_eq!(plain_quote.applied_coupon, None);
  assert_eq!(plain_quote.total_cents, 300.0);
  let plain_summary = bindings.call_format_quote_summary(&mut store, &plain_quote)?;
  assert_eq!(plain_summary, "ord-101 items=1 total=300c saved=0c");
  println!("OK plain: {plain_summary}");

  // 4. Typed error variants: empty-items, invalid-order-id, invalid-item, invalid-coupon
  let empty_items_err = bindings
    .call_evaluate_quote(
      &mut store,
      &OrderInput {
        coupon: None,
        items: vec![],
        order_id: "ord-103".to_owned(),
        tier: CustomerTier::Standard,
      },
    )?
    .expect_err("empty items should fail");
  assert!(matches!(empty_items_err, QuoteError::EmptyItems));

  let empty_id_err = bindings
    .call_evaluate_quote(
      &mut store,
      &OrderInput {
        coupon: None,
        items: vec![LineItem {
          quantity: 1.0,
          sku: "widget-a".to_owned(),
          unit_price_cents: 500.0,
        }],
        order_id: String::new(),
        tier: CustomerTier::Standard,
      },
    )?
    .expect_err("empty order-id should fail");
  assert!(matches!(empty_id_err, QuoteError::InvalidOrderId));

  let bad_item_err = bindings
    .call_evaluate_quote(
      &mut store,
      &OrderInput {
        coupon: None,
        items: vec![LineItem {
          quantity: 0.0,
          sku: "bad-sku".to_owned(),
          unit_price_cents: 500.0,
        }],
        order_id: "ord-104".to_owned(),
        tier: CustomerTier::Standard,
      },
    )?
    .expect_err("zero quantity should fail");
  assert!(matches!(bad_item_err, QuoteError::InvalidItem(ref sku) if sku == "bad-sku"));

  let bad_coupon_err = bindings
    .call_evaluate_quote(
      &mut store,
      &OrderInput {
        coupon: Some("VIP20".to_owned()),
        items: vec![LineItem {
          quantity: 1.0,
          sku: "good-sku".to_owned(),
          unit_price_cents: 500.0,
        }],
        order_id: "ord-105".to_owned(),
        tier: CustomerTier::Standard,
      },
    )?
    .expect_err("VIP20 on standard tier should fail");
  assert!(matches!(bad_coupon_err, QuoteError::InvalidCoupon(ref msg) if msg == "VIP20 requires pro or enterprise tier"));
  println!("OK errors verified: empty-items, invalid-order-id, invalid-item, invalid-coupon");

  Ok(())
}

fn main() -> ExitCode {
  let Some(component_path) = env::args().nth(1) else {
    eprintln!("Usage: pricing-rust-consumer <path-to-pricing.component.wasm>");
    return ExitCode::from(2);
  };
  if let Err(err) = run(&component_path) {
    eprintln!("Error: {err:?}");
    return ExitCode::from(1);
  }
  ExitCode::SUCCESS
}
