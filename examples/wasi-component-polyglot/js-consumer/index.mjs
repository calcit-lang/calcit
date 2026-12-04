import assert from "node:assert/strict";

const bindingsPath = process.env.PRICING_BINDINGS_PATH ?? "./bindings/pricing.js";
const { evaluateQuote, formatQuoteSummary, tierDiscountPercent } = await import(bindingsPath);

// 1. Enum -> f64
assert.equal(tierDiscountPercent("standard"), 0);
assert.equal(tierDiscountPercent("pro"), 10);
assert.equal(tierDiscountPercent("enterprise"), 20);

// 2. Valid order with coupon & multiple line items
const quote = evaluateQuote({
  coupon: "SAVE10",
  items: [
    { quantity: 2, sku: "widget-a", unitPriceCents: 1500 },
    { quantity: 1, sku: "widget-b", unitPriceCents: 2000 },
  ],
  orderId: "ord-100",
  tier: "pro",
});
assert.deepEqual(quote, {
  appliedCoupon: "SAVE10",
  discountCents: 1000,
  lineCount: 2,
  orderId: "ord-100",
  subtotalCents: 5000,
  totalCents: 4000,
});
const summary = formatQuoteSummary(quote);
assert.equal(summary, "ord-100 items=2 total=4000c saved=1000c coupon=SAVE10");
console.log("OK quote:", summary);

// 3. Valid order without coupon (Option::None -> undefined)
const plainQuote = evaluateQuote({
  coupon: undefined,
  items: [{ quantity: 3, sku: "bolt-m4", unitPriceCents: 100 }],
  orderId: "ord-101",
  tier: "standard",
});
assert.equal(plainQuote.appliedCoupon, undefined);
assert.equal(plainQuote.totalCents, 300);
const plainSummary = formatQuoteSummary(plainQuote);
assert.equal(plainSummary, "ord-101 items=1 total=300c saved=0c");
console.log("OK plain:", plainSummary);

// 4. Typed error variants throw ComponentError with .payload
const expectQuoteError = (order, expectedPayload) => {
  let caught = null;
  try {
    evaluateQuote(order);
  } catch (err) {
    caught = err;
  }
  assert.ok(caught, "expected evaluateQuote to throw ComponentError");
  assert.deepEqual(caught.payload, expectedPayload);
};

expectQuoteError(
  { coupon: undefined, items: [], orderId: "ord-103", tier: "standard" },
  { tag: "empty-items" },
);
expectQuoteError(
  {
    coupon: undefined,
    items: [{ quantity: 1, sku: "widget-a", unitPriceCents: 500 }],
    orderId: "",
    tier: "standard",
  },
  { tag: "invalid-order-id" },
);
expectQuoteError(
  {
    coupon: undefined,
    items: [{ quantity: 0, sku: "bad-sku", unitPriceCents: 500 }],
    orderId: "ord-104",
    tier: "standard",
  },
  { tag: "invalid-item", val: "bad-sku" },
);
expectQuoteError(
  {
    coupon: "VIP20",
    items: [{ quantity: 1, sku: "good-sku", unitPriceCents: 500 }],
    orderId: "ord-105",
    tier: "standard",
  },
  { tag: "invalid-coupon", val: "VIP20 requires pro or enterprise tier" },
);
console.log("OK errors verified: empty-items, invalid-order-id, invalid-item, invalid-coupon");
