// Vigilia をビルドし、読み取りだけのコマンドを公開リポジトリに対して実行して照合する。
// 使い方: bun --no-env-file .claude/skills/run-vigilia/smoke.mjs [rev] [owner/repo]
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const [rev = "v1.0.7", repo = "1llum1n4t1s/Vigilia"] = process.argv.slice(2);
const exe = join(root, "target", "debug", process.platform === "win32" ? "vigilia.exe" : "vigilia");
// 利用者のキャッシュに触れないよう隔離する。
const env = { ...process.env, VIGILIA_CACHE_DIR: join(tmpdir(), "vigilia-smoke-cache") };

const build = spawnSync("cargo", ["build", "--locked"], { cwd: root, stdio: "inherit" });
if (build.status !== 0) process.exit(build.status ?? 1);

let failed = 0;
function check(args, code, pattern) {
  const r = spawnSync(exe, args, { cwd: root, env, encoding: "utf8", timeout: 120000 });
  const out = `${r.stdout ?? ""}${r.stderr ?? ""}`;
  const ok = r.status === code && pattern.test(out);
  if (!ok) failed++;
  console.log(`\n${ok ? "OK" : "NG"} vigilia ${args.join(" ")} -> exit ${r.status} (期待 ${code})\n${out.trimEnd().split("\n").slice(0, 25).join("\n")}`);
}

check(["--version"], 0, /^vigilia \d+\.\d+\.\d+/);
check(["status", rev, "--repo", repo], 0, /./);
check(["status", rev, "--repo", repo, "--json"], 0, /^\s*\{/);
// 存在しないワークフローで絞ると「見つからない」(7) に変わる。
check(["status", rev, "--repo", repo, "--workflow", "no-such-workflow"], 7, /./);
check(["watch", rev, "--repo", repo, "--interval", "1"], 2, /./);
check(["budget"], 0, /./);
process.exit(failed ? 1 : 0);
