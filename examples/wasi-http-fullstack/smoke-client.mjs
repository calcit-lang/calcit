import assert from "node:assert/strict";
import { resolve, dirname } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const baseUrl = process.argv[2] || process.env.CALCIT_SERVER_URL || "http://127.0.0.1:8080";
const clientModulePath = process.argv[3] || process.env.CALCIT_CLIENT_MJS || resolve(here, "js-out/app.client.mjs");

const mod = await import(pathToFileURL(resolve(clientModulePath)).href);
const summary = await mod.run_smoke_$x_(baseUrl);
assert.equal(summary, "fullstack-smoke-ok:turns=12");
console.log(summary);
