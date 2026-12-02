#!/usr/bin/env node
// Writes `latest.json`, the manifest the app's updater reads at
// https://github.com/<repo>/releases/latest/download/latest.json: the version on
// offer, its notes, and where to download the archive with the signature that
// the app checks against the public key built into it.
//
// Everything comes from environment variables, so the workflow and a dry run
// by hand use the same code:
//
//   VERSION            the version, plain semver without the `v` (0.5.0)
//   TAG                the git tag of the release (v0.5.0)
//   GITHUB_REPOSITORY  owner/name, already set on GitHub Actions
//   ASSET              file name of the .app.tar.gz attached to the release
//   SIG                path to that archive's .sig file, written by `tauri build`
//   NOTES              path to the summary notes (release.mjs `summary` output)
//   OUT                where to write latest.json
//
// Fails, and writes nothing, when an input is missing, VERSION is not plain
// semver or the signature is empty: a manifest the app would refuse (or worse,
// one that points at an unsigned archive) must not reach the release.

import { readFileSync, writeFileSync } from "node:fs";

const INPUTS = ["VERSION", "TAG", "GITHUB_REPOSITORY", "ASSET", "SIG", "NOTES", "OUT"];

function fail(message) {
  console.error(`updater-manifest: ${message}`);
  process.exit(1);
}

const missing = INPUTS.filter((name) => !process.env[name]?.trim());
if (missing.length > 0) {
  fail(`missing environment variable${missing.length > 1 ? "s" : ""}: ${missing.join(", ")}`);
}
const { VERSION, TAG, GITHUB_REPOSITORY, ASSET, SIG, NOTES, OUT } = process.env;

// The updater compares versions as semver. release.mjs only produces X.Y.Z, so
// anything else (a `v` prefix, a pre-release suffix) is a mistake upstream.
if (!/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(VERSION)) {
  fail(`VERSION must be plain semver such as 0.5.0, got "${VERSION}"`);
}

function readText(path, what) {
  try {
    return readFileSync(path, "utf8").trim();
  } catch (error) {
    return fail(`cannot read ${what} at ${path}: ${error.code ?? error.message}`);
  }
}

const signature = readText(SIG, "the signature");
if (signature === "") {
  fail(`the signature file ${SIG} is empty`);
}

const manifest = {
  version: VERSION,
  // May be empty when a release only holds changes that stay out of the notes.
  notes: readText(NOTES, "the notes"),
  // Without milliseconds, which RFC 3339 allows but nobody needs.
  pub_date: new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
  platforms: {
    "darwin-aarch64": {
      signature,
      url: `https://github.com/${GITHUB_REPOSITORY}/releases/download/${encodeURIComponent(TAG)}/${encodeURIComponent(ASSET)}`,
    },
  },
};

writeFileSync(OUT, `${JSON.stringify(manifest, null, 2)}\n`);
console.log(`Updater manifest for ${VERSION} written to ${OUT}`);
