#!/usr/bin/env node
// Plans the next release from the git history, the Apple way:
//
//   version (CFBundleShortVersionString)  the last `v*` tag, bumped by the
//     Conventional Commits made since: a breaking change bumps the major,
//     a `feat` the minor, anything else the patch;
//   build (CFBundleVersion)  the number of commits on main, which only grows.
//
// Also writes the release notes, and a summary of them (the change sections
// alone, which the updater shows next to the new version). On GitHub Actions,
// the step outputs `version`, `build`, `tag`, `notes` and `summary` (the two
// files) feed the next steps.
//
//   node scripts/release.mjs   # dry run: prints the plan and the notes
//
// Fails when nothing was committed since the last tag: there is nothing to ship.

import { execFileSync } from "node:child_process";
import { appendFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const git = (...args) => execFileSync("git", args, { encoding: "utf8" }).trim();

function lastTag() {
  try {
    return git("describe", "--tags", "--abbrev=0", "--match", "v[0-9]*");
  } catch {
    return null; // first release
  }
}

const FIELD = "\x1f";
const RECORD = "\x1e";
const HEADER = /^(?<type>[a-z]+)(?:\((?<scope>[^)]*)\))?(?<bang>!)?: (?<description>.+)$/;

function commitsSince(tag) {
  const log = git("log", tag ? `${tag}..HEAD` : "HEAD", "--no-merges", `--format=%s${FIELD}%b${RECORD}`);
  return log
    .split(RECORD)
    .map((record) => record.trim())
    .filter(Boolean)
    .map((record) => {
      const [subject, body = ""] = record.split(FIELD).map((part) => part.trim());
      const header = HEADER.exec(subject)?.groups;
      return {
        type: header?.type ?? "other",
        description: header?.description ?? subject,
        breaking: Boolean(header?.bang) || /^BREAKING[ -]CHANGE:/m.test(body),
      };
    });
}

function nextVersion(tag, commits) {
  const [major, minor, patch] = (tag ?? "v0.0.0").replace(/^v/, "").split(".").map(Number);
  if (commits.some((c) => c.breaking)) return `${major + 1}.0.0`;
  if (commits.some((c) => c.type === "feat")) return `${major}.${minor + 1}.0`;
  return `${major}.${minor}.${patch + 1}`;
}

// Each commit goes in the first section that takes it. Docs, CI, tests and
// style changes do not touch the app: they stay out of the notes.
const SECTIONS = [
  ["Breaking changes", (c) => c.breaking],
  ["New", (c) => c.type === "feat"],
  ["Fixes", (c) => c.type === "fix"],
  ["Under the hood", (c) => ["perf", "refactor", "build", "chore", "other"].includes(c.type)],
];

const capitalize = (text) => text.charAt(0).toUpperCase() + text.slice(1);

function changeSections(commits) {
  const lines = [];
  const left = new Set(commits);
  for (const [title, takes] of SECTIONS) {
    const items = [...left].filter(takes);
    if (items.length === 0) continue;
    items.forEach((c) => left.delete(c));
    lines.push(`## ${title}`, "", ...items.map((c) => `- ${capitalize(c.description)}`), "");
  }
  return lines;
}

// Empty when every commit is one that stays out of the notes.
function releaseSummary(commits) {
  const text = changeSections(commits).join("\n").trimEnd();
  return text === "" ? "" : `${text}\n`;
}

function releaseNotes({ version, build, previous, commits }) {
  const lines = changeSections(commits);

  const dmg = `Abajoue_${version}_aarch64.dmg`;
  lines.push(
    "## Install",
    "",
    "From this version on, an installed Abajoue offers new versions by itself and installs them on a click. The DMG is for a first install or a reinstall:",
    "",
    `1. Download \`${dmg}\` below (Apple Silicon).`,
    "2. Open it and drag **Abajoue** to **Applications** (replace the old copy if there is one). Your history is kept.",
    "3. The app is signed with a self-signed certificate made for this project, not notarized by Apple: after a first blocked launch, click **Open Anyway** in **System Settings › Privacy & Security**, or run:",
    "   ```bash",
    "   xattr -dr com.apple.quarantine /Applications/Abajoue.app",
    "   ```",
    "4. Grant **Accessibility** once in **System Settings › Privacy & Security › Accessibility** so that ↵ pastes, otherwise it only copies. Updates keep it, because every release is signed with the same certificate. Coming from 0.5.0 or older (signed ad hoc), remove Abajoue from that list and add it again one last time: the app reminds you.",
    "",
    "## Details",
    "",
    `- Version **${version}**, build **${build}** (\`CFBundleShortVersionString\` / \`CFBundleVersion\`)`,
    "- macOS, arm64, signed with the project's self-signed certificate, built by GitHub Actions",
  );

  const repo = process.env.GITHUB_REPOSITORY;
  if (repo && previous) {
    lines.push(`- Changes: https://github.com/${repo}/compare/${previous}...v${version}`);
  }
  return `${lines.join("\n")}\n`;
}

const previous = lastTag();
const commits = commitsSince(previous);
if (commits.length === 0) {
  console.error(`Nothing committed since ${previous}: no release to make.`);
  process.exit(1);
}

const version = nextVersion(previous, commits);
const build = git("rev-list", "--count", "HEAD");
const tag = `v${version}`;
const dir = process.env.RUNNER_TEMP ?? tmpdir();
const notes = join(dir, "abajoue-release-notes.md");
const summary = join(dir, "abajoue-release-summary.md");
const text = releaseNotes({ version, build, previous, commits });
writeFileSync(notes, text);
writeFileSync(summary, releaseSummary(commits));

console.log(`${previous ?? "(no tag)"} → ${tag}, build ${build}, from ${commits.length} commits`);
console.log(`Release notes in ${notes} (summary in ${summary}):\n\n${text}`);

if (process.env.GITHUB_OUTPUT) {
  appendFileSync(
    process.env.GITHUB_OUTPUT,
    `version=${version}\nbuild=${build}\ntag=${tag}\nnotes=${notes}\nsummary=${summary}\n`,
  );
}
