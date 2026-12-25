**English** | [日本語](README.ja.md)

# Vigilia

A small CLI that watches GitHub Actions **without spending your REST rate limit** (5,000/hour, shared by all sessions). It uses only GraphQL (separate quota) and `GET /rate_limit`, and shares results between sessions through a file cache (TTL 15 s, no daemon). Full details: [README.ja.md](README.ja.md).

## Installation

```powershell
irm https://raw.githubusercontent.com/1llum1n4t1s/Vigilia/main/install.ps1 | iex   # Windows x64
```

```sh
curl -fsSL https://raw.githubusercontent.com/1llum1n4t1s/Vigilia/main/install.sh | sh   # macOS arm64, Linux x86_64/aarch64 (glibc)
```

Binaries come from https://vigilia.kagayoi.com (SHA-256 checked; Windows is Authenticode-signed). Pin with `sh -s -- --version 1.0.1` or `-Version` via a script block. Or `cargo install --git https://github.com/1llum1n4t1s/Vigilia`. Intel Macs are unsupported. Auth: `GH_TOKEN` / `GITHUB_TOKEN`, else `gh auth token`; the token is never logged.

## Usage

```text
vigilia watch  [<run-id|sha|HEAD|tag|rev>] [--repo O/R] [--workflow W] [--event E] [--interval 20] [--timeout 3600] [--wait-for-runs 120] [--ttl 15] [--no-cache]
vigilia status [<run-id|sha|HEAD|tag|rev>] [--repo O/R] [--workflow W] [--event E] [--json]
vigilia runs   [<sha|HEAD|branch>] [--workflow W] [--event E] [--since T] [--wait S] [--json]
vigilia budget [--json]
```

- A SHA target waits for every workflow of the commit; failure > cancelled > success. `--workflow` (name, path or file name, exact) and `--event` narrow it; the newest run per (workflow, event) counts.
- `watch` / `status` also accept a tag, branch or any rev (e.g. `v1.0.5`, `origin/main`): resolved with local git first (`--repo` omitted or matching a local github.com remote), else via GitHub GraphQL (token needed). `HEAD` / `@` expressions (`HEAD~1`, `@{u}`) always resolve with local git, regardless of `--repo`. Pinned to a SHA at start; later pushes are not followed. Remote-tracking refs resolve locally only and may be stale.
- When no run appears within `watch --wait-for-runs` (exit 7), the error lists likely causes (`on:` conditions, `[skip ci]`, a non-latest commit in a batch push, Actions disabled), suggests `vigilia runs <sha7> --repo <repo>`, and, when filtered, lists the runs the commit does have (up to 10).
- `runs` lists runs without judging them (replaces `gh run list`); `budget` replaces `gh api rate_limit`.
- Requests are sequential. `watch` and `runs --wait` wait out rate limits; `status` does not wait and exits 5. `watch` / `status` never conclude from a stale cache; `runs` may list a stale one with a warning. Cache: `VIGILIA_CACHE_DIR` overrides the location.
- At most 50 suites per commit are fetched; when truncated, success/cancel/"no run" become errors, and so does failure when filtered by `--workflow` / `--event`.

## Exit codes

| Code | Meaning |
| ---: | --- |
| 0 | Success (skipped and neutral count as success) |
| 1 | Failure (failure / timed_out / startup_failure / action_required) |
| 2 | Invalid input, authentication, network or API error |
| 3 | Cancelled (cancelled / stale) |
| 4 | `watch` stopped by `--timeout` |
| 5 | Could not reach a conclusion because of rate limiting |
| 6 | `status`: the target is still running or queued |
| 7 | The target (repository, commit, branch or run) was not found, or no (matching) run exists yet; `runs`: no matching run found |

## Development

`cargo build --locked`, `cargo test --locked`, `cargo clippy --locked --all-targets -- -D warnings`. See [DESIGN.md](DESIGN.md) and [AGENTS.md](AGENTS.md).

## License

[MIT](LICENSE)
