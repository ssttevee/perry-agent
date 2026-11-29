// Tests of the pure helpers of introspect.mjs. Run: node --test docker/runner/pi/introspect/
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { findPackageRoot, readPerrySettings } from "./introspect.mjs";

function makePackage(perry) {
  const dir = mkdtempSync(join(tmpdir(), "perry-intro-"));
  writeFileSync(join(dir, "package.json"), JSON.stringify({ name: "x", perry }));
  return dir;
}

test("reads a schema that the package names", () => {
  const dir = makePackage({ settings: { key: "k", schema: "./s.json" } });
  writeFileSync(join(dir, "s.json"), JSON.stringify({ type: "object" }));
  assert.deepEqual(readPerrySettings(dir), { key: "k", schema: { type: "object" } });
});

test("refuses a schema path outside the package", () => {
  const dir = makePackage({ settings: { key: "k", schema: "../outside.json" } });
  writeFileSync(join(dir, "..", "outside.json"), "{}");
  assert.equal(readPerrySettings(dir), undefined);
  const abs = makePackage({ settings: { key: "k", schema: "/etc/hosts" } });
  assert.equal(readPerrySettings(abs), undefined);
});

test("refuses a symbolic link that leaves the package", () => {
  const dir = makePackage({ settings: { key: "k", schema: "./link.json" } });
  const other = mkdtempSync(join(tmpdir(), "perry-other-"));
  writeFileSync(join(other, "secret.json"), JSON.stringify({ secret: true }));
  symlinkSync(join(other, "secret.json"), join(dir, "link.json"));
  assert.equal(readPerrySettings(dir), undefined);
});

test("refuses a missing key, a missing file and bad JSON", () => {
  const a = makePackage({ settings: { schema: "./s.json" } });
  assert.equal(readPerrySettings(a), undefined);
  const b = makePackage({ settings: { key: "k", schema: "./none.json" } });
  assert.equal(readPerrySettings(b), undefined);
  const c = makePackage({ settings: { key: "k", schema: "./s.json" } });
  writeFileSync(join(c, "s.json"), "not json");
  assert.equal(readPerrySettings(c), undefined);
  assert.equal(readPerrySettings(undefined), undefined);
});

test("finds the nearest package root", () => {
  const dir = makePackage(undefined);
  mkdirSync(join(dir, "ext", "deep"), { recursive: true });
  assert.equal(findPackageRoot(join(dir, "ext", "deep")), dir);
});
