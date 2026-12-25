//! サブコマンドの実装(watch / status / runs / budget)。

use crate::error::{Result, VigiliaError, exit};
use crate::github::{Client, Resource};
use crate::model::{Overall, RunFilter, RunInfo, Snapshot};
use crate::render;
use crate::service::{Fetched, Resolver, Source};
use crate::target::{self, Target, TargetSpec};
use crate::{BudgetArgs, RunsArgs, StatusArgs, TargetArgs, WatchArgs};
use jiff::{Timestamp, ZonedDateTime};
use serde_json::json;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// 取得間隔の下限。二次レート制限と共有 API への負荷を避けるための安全弁。
const MIN_INTERVAL_SECS: u64 = 5;

/// 引数から (repo, target) を確定し、Resolver を作る。
fn build_resolver(a: &TargetArgs, cmd: &str) -> Result<Resolver> {
    let spec = target::parse_target(cmd, a.target.as_deref().unwrap_or("HEAD"))?;
    let filter = RunFilter {
        workflow: a.workflow.clone(),
        event: a.event.clone(),
        since: None,
    };
    if matches!(spec, TargetSpec::Ready(Target::Run(_))) && !filter.is_unfiltered() {
        return Err(VigiliaError::Usage(
            "--workflow / --event は SHA・HEAD 指定のときだけ使えます(run id は 1 つの run を指すため)"
                .into(),
        ));
    }
    let repo = match (&a.repo, &spec) {
        (Some(r), _) => Some(target::parse_repo(r)?),
        // run id は repo 不要(run から逆引きできる)。省略時は推定しない。
        (None, TargetSpec::Ready(Target::Run(_))) => None,
        (None, _) => Some(target::infer_repo(cmd, a.target.as_deref())?),
    };
    let target = match spec {
        TargetSpec::Ready(t) => t,
        TargetSpec::Rev(s) => {
            let repo = repo.as_ref().expect("rev 対象には repo が必須");
            resolve_rev(&s, repo, a.repo.is_none())?
        }
    };
    let filter = (!filter.is_unfiltered()).then_some(filter);
    Ok(Resolver::new(
        repo,
        target,
        !a.no_cache,
        Duration::from_secs(a.ttl),
        filter,
    ))
}

/// 手元の git で `repo` の rev を解決してよいか。`--repo` 省略時(カレントの remote から推定済み)は常に可。
/// 指定時は、手元の github.com の remote のどれかと(大小無視で)一致するときだけ可。
fn local_git_usable(repo: &(String, String), repo_omitted: bool) -> bool {
    if repo_omitted {
        return true;
    }
    target::github_remotes().is_ok_and(|rs| {
        rs.iter()
            .any(|(o, n)| o.eq_ignore_ascii_case(&repo.0) && n.eq_ignore_ascii_case(&repo.1))
    })
}

/// `HEAD`・`@` 起点の式(`HEAD~1`・`@{u}` など)か。手元の作業ツリーに依存するため GitHub へは送らない。
/// `header-fix`・`@foo`・`HEAD@foo` のような正当なタグ・ブランチ名は含めない。区切りには、git が ref 名に
/// 使えないと定める `~` `^` `:` `@{` だけを使う(`@` 単体は ref 名に使える)。
fn is_head_expression(s: &str) -> bool {
    let is_suffix =
        |rest: &str| rest.is_empty() || rest.starts_with(['~', '^', ':']) || rest.starts_with("@{");
    if let Some(rest) = s.strip_prefix('@') {
        return is_suffix(rest) || rest.starts_with('{');
    }
    s.get(..4).is_some_and(|h| h.eq_ignore_ascii_case("HEAD")) && is_suffix(&s[4..])
}

/// タグ・ブランチ・rev をコミット SHA(40 桁)の対象へ固定する。
/// 手元の git → GitHub(GraphQL)の順に解決し、どちらも無理なら使用エラー。
fn resolve_rev(s: &str, repo: &(String, String), repo_omitted: bool) -> Result<Target> {
    let mut resolved = None;
    // HEAD 起点の式は `HEAD` 単体と同じく、`--repo` と無関係に手元の作業ツリーで解決する。
    let head = is_head_expression(s);
    if (head || local_git_usable(repo, repo_omitted))
        && let Some(sha) = target::rev_parse_commit(s)
    {
        resolved = Some((sha, "手元の git で解決"));
    }
    if resolved.is_none() && !head {
        let expr = format!("{s}^{{commit}}");
        if let Some(sha) = Client::new()?.resolve_commit(repo, &expr)? {
            resolved = Some((sha, "GitHub 上で解決"));
        }
    }
    let Some((sha, how)) = resolved else {
        if head {
            return Err(VigiliaError::Usage(format!(
                "対象 '{s}' を手元の git でコミットへ解決できません(HEAD・@ 起点の式は GitHub 上では解決しません)。\
                 リポジトリの中で実行するか、SHA・ブランチ名・タグ名を指定してください"
            )));
        }
        return Err(VigiliaError::Usage(format!(
            "対象 '{s}' をコミットへ解決できません(SHA・run id・HEAD のどれでもなく、手元の git にも {}/{} の GitHub 上にも該当するタグ・ブランチ・rev がありません)。\
             リモート追跡ブランチ(origin/main など)は手元の git でだけ解決できます。\
             GitHub 上のブランチ名(例: main)かタグ名(例: v1.0.5)を指定してください",
            repo.0, repo.1
        )));
    };
    match target::commit_target(&sha) {
        Some(t) => {
            eprintln!("対象 '{s}' を {} として扱います({how})", render::short_sha(&sha));
            Ok(t)
        }
        None => Err(VigiliaError::Api(format!(
            "GitHub が返したコミット ID を解釈できません: '{s}'"
        ))),
    }
}

/// 絞り込み条件の表示用ラベル(例: `workflow=release.yml, event=push`)。無ければ None。
fn filter_label(a: &TargetArgs) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(w) = &a.workflow {
        parts.push(format!("workflow={w}"));
    }
    if let Some(e) = &a.event {
        parts.push(format!("event={e}"));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// `--workflow` / `--event` で絞り込んでいるか(結論の確定規則が変わる。`conclusive_overall` を参照)。
fn is_filtered(a: &TargetArgs) -> bool {
    a.workflow.is_some() || a.event.is_some()
}

/// レート制限時の待ち時間。示された時間を尊重しつつ、`--interval` より短くはしない。
fn rate_wait(interval: Duration, retry_after: Option<Duration>) -> Duration {
    retry_after.unwrap_or(interval).max(interval)
}

/// `--interval` が最小間隔未満なら使い方エラーにする。
fn check_interval(secs: u64) -> Result<()> {
    if secs < MIN_INTERVAL_SECS {
        return Err(VigiliaError::Usage(format!(
            "--interval は {MIN_INTERVAL_SECS} 秒以上にしてください(API 負荷と二次レート制限の回避のため)"
        )));
    }
    Ok(())
}

/// レート制限で待つ。待つと期限(`limit`)に達するなら `RateLimited`(`retry_after` は元の値のまま)を返し、
/// そうでなければ `notice: N秒待機して再開します` を出して待つ。
fn wait_rate_limit(
    started: Instant,
    limit: Duration,
    interval: Duration,
    retry_after: Option<Duration>,
    notice: &str,
    message: &str,
) -> Result<()> {
    let w = rate_wait(interval, retry_after);
    if started.elapsed().saturating_add(w) >= limit {
        return Err(VigiliaError::RateLimited {
            retry_after,
            message: message.to_string(),
        });
    }
    eprintln!("{notice}: {}秒待機して再開します", w.as_secs());
    std::thread::sleep(w);
    Ok(())
}

/// 次の取得までの待ち時間。期限までの残りが `MIN_INTERVAL_SECS` 未満なら、もう取得しない(None)。
/// 残りの端数だけ待って再取得すると、直前の取得から 5 秒未満の間隔で API を叩いてしまうため、
/// その場合は呼び出し側が期限処理(タイムアウト / 未検出)へ進む。
fn next_poll_wait(elapsed: Duration, limit: Duration, interval: Duration) -> Option<Duration> {
    let remaining = limit.saturating_sub(elapsed);
    (remaining >= Duration::from_secs(MIN_INTERVAL_SECS)).then(|| interval.min(remaining))
}

/// 結論 → 終了コード。
fn overall_code(o: Overall) -> i32 {
    match o {
        Overall::Success => exit::SUCCESS,
        Overall::Failure => exit::FAILURE,
        Overall::Cancelled => exit::CANCELLED,
        Overall::InProgress => exit::IN_PROGRESS,
        Overall::NoRuns => exit::NOT_FOUND,
    }
}

// ---------------------------------------------------------------------------
// status
// ---------------------------------------------------------------------------

/// `status` の結論(表示用の `Overall`)と終了コード。
/// レート制限で古いキャッシュしか得られなかったときは、その断面は表示するが結論としては扱わず、
/// 終了コード 5(結論を得られなかった)にする。年齢の上限が無い古い結果で 0 / 1 / 3 / 7 を
/// 返すと、呼び出し側が古い状態を現在の結論と誤解するため。
fn status_verdict(f: &Fetched, filtered: bool) -> Result<(Overall, i32)> {
    if f.source == Source::StaleCache {
        return Ok((f.snapshot.overall(), exit::RATE_LIMITED));
    }
    let overall = f.snapshot.conclusive_overall(filtered)?;
    Ok((overall, overall_code(overall)))
}

/// `status --json` の出力。古いキャッシュ(StaleCache)のときは結論ではないので `overall` を null にし、
/// 古い断面から計算した値は追加フィールド `stale_overall` へ入れる(通常時のフィールドは変えない)。
fn status_json(f: &Fetched, overall: Overall, filter: &TargetArgs) -> serde_json::Value {
    let stale = f.source == Source::StaleCache;
    let mut out = json!({
        "overall": if stale { serde_json::Value::Null } else { json!(overall) },
        "source": f.source.as_str(),
        "age_secs": f.age.as_secs(),
        "filter": { "workflow": filter.workflow, "event": filter.event },
        "snapshot": f.snapshot,
    });
    if stale {
        out["stale_overall"] = json!(overall);
    }
    out
}

pub fn status(a: &StatusArgs) -> Result<i32> {
    let mut resolver = build_resolver(&a.target, "status")?;
    let fetched = resolver.get()?;
    let (overall, code) = status_verdict(&fetched, is_filtered(&a.target))?;
    let stale = fetched.source == Source::StaleCache;
    if stale {
        eprintln!(
            "警告: レート制限のため古いキャッシュ({}秒前)の断面です。現在の結論を得られていません",
            fetched.age.as_secs()
        );
    }
    if a.json {
        let out = status_json(&fetched, overall, &a.target);
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    } else {
        if let Some(l) = filter_label(&a.target) {
            println!("絞り込み: {l}");
        }
        print!("{}", render::render_snapshot(&fetched.snapshot, Timestamp::now(), stale));
        println!("{}", source_line(&fetched));
    }
    Ok(code)
}

/// 取得元と GraphQL コストの 1 行表示。
fn source_line(f: &Fetched) -> String {
    let src = match f.source {
        Source::Api => "GraphQL で取得".to_string(),
        Source::Cache => format!("共有キャッシュ({}秒前)", f.age.as_secs()),
        Source::StaleCache => format!(
            "古いキャッシュ({}秒前。レート制限のため再取得できません)",
            f.age.as_secs()
        ),
    };
    match (&f.source, &f.snapshot.cost) {
        (Source::Api, Some(c)) => format!(
            "[{src} / cost {} / GraphQL 残り {} / リセット {}]",
            c.cost, c.remaining, c.reset_at
        ),
        _ => format!("[{src}]"),
    }
}

// ---------------------------------------------------------------------------
// runs
// ---------------------------------------------------------------------------

/// `--since` を RFC 3339 として解釈する。
fn parse_since(s: &str) -> Result<Timestamp> {
    s.trim().parse::<Timestamp>().map_err(|e| {
        VigiliaError::Usage(format!(
            "--since は RFC 3339 形式で指定してください(例: 2026-11-18T09:00:00Z): {e}"
        ))
    })
}

pub fn runs(a: &RunsArgs) -> Result<i32> {
    check_interval(a.interval)?;
    let target = target::parse_runs_target(a.target.as_deref().unwrap_or("HEAD"))?;
    let repo = match &a.repo {
        Some(r) => target::parse_repo(r)?,
        None => target::infer_repo("runs", a.target.as_deref())?,
    };
    let filter = RunFilter {
        workflow: a.workflow.clone(),
        event: a.event.clone(),
        since: a.since.as_deref().map(parse_since).transpose()?,
    };
    let mut resolver = Resolver::new(
        Some(repo),
        target,
        !a.no_cache,
        Duration::from_secs(a.ttl),
        None,
    );
    let started = Instant::now();
    let wait = Duration::from_secs(a.wait);
    let interval = Duration::from_secs(a.interval);

    loop {
        match resolver.get() {
            Ok(f) => {
                let found = f.snapshot.runs(&filter);
                let stale = f.source == Source::StaleCache;
                if !found.is_empty() {
                    if stale {
                        eprintln!(
                            "警告: レート制限のため古いキャッシュ({}秒前)の結果です",
                            f.age.as_secs()
                        );
                    }
                    if f.snapshot.suites_truncated {
                        // 一致があれば 0 を返せる(一致が 0 件なら下で即エラーにする)ので、
                        // 取りこぼしは注記だけにする(JSON の形は変えない)。
                        eprintln!(
                            "注記: check suite が取得上限(50 件)を超えているため、一覧は不完全な可能性があります"
                        );
                    }
                    print_runs(&f, &found, a.json);
                    return Ok(exit::SUCCESS);
                }
                if stale {
                    // 古いキャッシュで「無い」とは断定できない。示された時間だけ待って再取得する。
                    wait_rate_limit(
                        started,
                        wait,
                        interval,
                        f.retry_after,
                        "レート制限中",
                        "古いキャッシュのまま --wait に達します",
                    )?;
                    continue;
                }
                // check suite が切り捨てられていて一致が 0 件なら、一致する run を取りこぼした可能性があり
                // 「無い」(7)とは断定できない。取りこぼした 51 件目以降は待っても取得できないため、
                // 期限まで待たず切り捨てを理由とするエラー(2)にする(`watch` と同じ)。
                if let Some(e) = truncated_no_match_error(&f.snapshot) {
                    return Err(e);
                }
                // 期限までの残りが最小間隔未満なら、もう取得せず「見つからない」で終える。
                let Some(pause) = next_poll_wait(started.elapsed(), wait, interval) else {
                    if a.json {
                        println!("[]");
                    }
                    eprintln!(
                        "条件に合う run は見つかりませんでした({} @ {})",
                        f.snapshot.repo,
                        render::short_sha(&f.snapshot.sha)
                    );
                    return Ok(exit::NOT_FOUND);
                };
                std::thread::sleep(pause);
            }
            Err(VigiliaError::RateLimited { retry_after, message }) => {
                let notice = format!("レート制限({message})");
                wait_rate_limit(started, wait, interval, retry_after, &notice, &message)?;
            }
            Err(e) => return Err(e),
        }
    }
}

/// `runs` で一致が 0 件のとき、suite の切り捨てがあれば「見つからない」とは言えないためのエラー。
fn truncated_no_match_error(snap: &Snapshot) -> Option<VigiliaError> {
    snap.suites_truncated.then(|| {
        VigiliaError::Api(
            "check suite が取得上限(50 件)を超えており、条件に合う run が無いと断定できません。\
             GitHub の画面で確認してください"
                .into(),
        )
    })
}

fn print_runs(f: &Fetched, runs: &[RunInfo], json: bool) {
    if json {
        println!("{}", serde_json::to_string_pretty(runs).unwrap_or_default());
    } else {
        print!("{}", render::render_runs(&f.snapshot.repo, &f.snapshot.sha, runs));
        println!("{}", source_line(f));
    }
}

// ---------------------------------------------------------------------------
// watch
// ---------------------------------------------------------------------------

/// `f` がレート制限で失敗する間、`timeout` の範囲で待って再試行する。ほかの失敗はそのまま返す。
fn retry_rate_limited<T>(
    started: Instant,
    timeout: Duration,
    interval: Duration,
    mut f: impl FnMut() -> Result<T>,
) -> Result<T> {
    loop {
        match f() {
            Err(VigiliaError::RateLimited {
                retry_after,
                message,
            }) => {
                let notice = format!("レート制限({message})");
                wait_rate_limit(started, timeout, interval, retry_after, &notice, &message)?;
            }
            r => return r,
        }
    }
}

pub fn watch(a: &WatchArgs) -> Result<i32> {
    check_interval(a.interval)?;
    if a.timeout == 0 {
        return Err(VigiliaError::Usage("--timeout は 1 以上にしてください".into()));
    }
    let started = Instant::now();
    let timeout = Duration::from_secs(a.timeout);
    let interval = Duration::from_secs(a.interval);
    // タグ・ブランチを GitHub で解決する間のレート制限も、取得中と同じく待って再開する。
    let mut resolver = retry_rate_limited(started, timeout, interval, || {
        build_resolver(&a.target, "watch")
    })?;
    // `--wait-for-runs` は対象が決まってから数える(解決の待機時間を含めない)。
    let resolved_at = Instant::now();
    // job ごとの直近表示ラベル。変化したものだけを出力する。
    let mut seen = Seen::new();
    let mut header_printed = false;
    let mut stale_warned = false;

    loop {
        match resolver.get() {
            Ok(f) => {
                if f.source == Source::StaleCache && !stale_warned {
                    eprintln!(
                        "警告: レート制限のため古いキャッシュ({}秒前)で継続します",
                        f.age.as_secs()
                    );
                    stale_warned = true;
                }
                if !header_printed && !f.snapshot.suites.is_empty() {
                    let flt = filter_label(&a.target)
                        .map(|l| format!("({l})"))
                        .unwrap_or_default();
                    println!(
                        "{} @ {} を監視します{flt}",
                        f.snapshot.repo,
                        render::short_sha(&f.snapshot.sha)
                    );
                    header_printed = true;
                }
                print_changes(&f.snapshot, &mut seen);
                match watch_step(
                    &f,
                    is_filtered(&a.target),
                    resolved_at.elapsed(),
                    Duration::from_secs(a.wait_for_runs),
                )? {
                    WatchStep::Finish(overall) => {
                        print_final(&f.snapshot, overall);
                        return Ok(overall_code(overall));
                    }
                    WatchStep::NoRunsExpired => {
                        return Err(VigiliaError::NotFound(no_runs_message(
                            a.wait_for_runs,
                            &f.snapshot,
                            filter_label(&a.target).as_deref(),
                            f.all_runs.as_deref().unwrap_or(&[]),
                        )));
                    }
                    // レート制限で古いキャッシュを返された場合は、結論も未検出の期限も確定させず、
                    // 示された待ち時間の間 API を叩かずに待って再取得する。
                    WatchStep::StaleWait => {
                        wait_rate_limit(
                            started,
                            timeout,
                            interval,
                            f.retry_after,
                            "レート制限中",
                            "古いキャッシュのまま --timeout に達します",
                        )?;
                        continue;
                    }
                    WatchStep::Poll => {}
                }
            }
            Err(VigiliaError::RateLimited { retry_after, message }) => {
                // 落とさずに、示された時間(分からなければ interval)だけ待って再開する。
                let notice = format!("レート制限({message})");
                wait_rate_limit(started, timeout, interval, retry_after, &notice, &message)?;
                continue;
            }
            Err(e) => return Err(e),
        }

        // 期限までの残りが最小間隔未満なら、もう取得せずタイムアウトで終える。
        let Some(pause) = next_poll_wait(started.elapsed(), timeout, interval) else {
            println!("タイムアウト: {}秒経っても完了しませんでした", a.timeout);
            return Ok(exit::TIMEOUT);
        };
        std::thread::sleep(pause);
    }
}

/// `watch` の 1 回の取得結果に対する次の動作。
#[derive(Debug, PartialEq, Eq)]
enum WatchStep {
    /// 結論が確定した(終了コードへ)。
    Finish(Overall),
    /// run が現れないまま `--wait-for-runs` を超えた(未検出)。
    NoRunsExpired,
    /// 古いキャッシュしか得られていない。結論を確定させず、待ってから再取得する。
    StaleWait,
    /// 通常どおり次の取得まで待つ。
    Poll,
}

/// 取得結果から `watch` の次の動作を決める。古いキャッシュ(レート制限の代替)の間は、
/// 終端の結論も NoRuns の期限切れも確定させない。年齢の上限が無い古い断面で
/// 「完了」「未検出」と判断すると、現在の状態と食い違うため。
fn watch_step(
    f: &Fetched,
    filtered: bool,
    elapsed: Duration,
    wait_for_runs: Duration,
) -> Result<WatchStep> {
    if f.source == Source::StaleCache {
        return Ok(WatchStep::StaleWait);
    }
    let overall = f.snapshot.conclusive_overall(filtered)?;
    if overall.is_terminal() {
        return Ok(WatchStep::Finish(overall));
    }
    if overall == Overall::NoRuns && elapsed >= wait_for_runs {
        return Ok(WatchStep::NoRunsExpired);
    }
    Ok(WatchStep::Poll)
}

/// 案内文に挙げる既存 run の最大件数。
const MAX_LISTED_RUNS: usize = 10;

/// `watch` の run 未検出(exit 7)の文。`filter` は絞り込みの表示ラベル、`all_runs` は絞り込む前の run 一覧。
fn no_runs_message(
    wait_secs: u64,
    snap: &Snapshot,
    filter: Option<&str>,
    all_runs: &[RunInfo],
) -> String {
    let at = format!("{} @ {}", snap.repo, render::short_sha(&snap.sha));
    let sha7 = render::short_sha(&snap.sha);
    let (Some(label), false) = (filter, all_runs.is_empty()) else {
        let label = filter.map(|l| format!("({l})")).unwrap_or_default();
        return format!(
            "{wait_secs}秒待っても {at} に GitHub Actions の run が現れませんでした{label}。\
             考えられる原因: ワークフローの on: の条件(branches / tags / paths)に合わない、\
             コミットメッセージの [skip ci] など、まとめて push したうちの最新でないコミット\
             (push の run は最新のコミットにだけ付きます)、Actions が無効。\
             同じ指定で繰り返しても現れない可能性が高いため、vigilia runs {sha7} --repo {} で run の有無を確かめてください。\
             push 直後で遅れているだけなら --wait-for-runs <秒>(今回 {wait_secs})で待機を延ばせます",
            snap.repo
        );
    };
    // (workflow のパスか表示名, event) で重複を除き、最大件数まで挙げる。
    let mut seen: Vec<(String, String)> = Vec::new();
    let mut listed: Vec<String> = Vec::new();
    for r in all_runs {
        let id = r.workflow_path.clone().or_else(|| r.workflow.clone()).unwrap_or_default();
        let event = r.event.clone().unwrap_or_default();
        if seen.contains(&(id.clone(), event.clone())) {
            continue;
        }
        seen.push((id, event.clone()));
        let name = r.workflow.as_deref().or(r.workflow_path.as_deref()).unwrap_or("?");
        let mut detail = Vec::new();
        if let Some(p) = r.workflow_path.as_deref().filter(|p| *p != name) {
            detail.push(p.to_string());
        }
        if !event.is_empty() {
            detail.push(event);
        }
        listed.push(if detail.is_empty() {
            name.to_string()
        } else {
            format!("{name}({})", detail.join(", "))
        });
    }
    let rest = listed.len().saturating_sub(MAX_LISTED_RUNS);
    listed.truncate(MAX_LISTED_RUNS);
    let mut list = listed.join(", ");
    if rest > 0 {
        list.push_str(&format!(", ほか {rest} 件"));
    }
    format!(
        "{wait_secs}秒待っても {at} に {label} に合う run が現れませんでした。\
         このコミットにある run: {list}。\
         --workflow は表示名・パス・ファイル名との完全一致(大文字小文字を区別)、\
         --event はイベント名との一致です。指定を確かめてください。\
         後から起動する run を待つなら --wait-for-runs <秒>(今回 {wait_secs})で延ばせます"
    )
}

/// suite の識別子。suite の並び順が変わっても同じ suite を同じキーで追えるようにする。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SuiteKey {
    /// run id を持つ suite。
    Run(u64),
    /// run id を持たない suite(app 名と、同じ app の中での出現順)。
    App(String, usize),
}

/// 直近に表示したラベル。キーは (suite, job 名と同名 job の中での出現順。suite 自身は None)。
type Seen = HashMap<(SuiteKey, Option<(String, usize)>), &'static str>;

/// 状態が変わった job(と suite)だけを `[HH:MM:SS]` 付きで出力する。
fn print_changes(snap: &Snapshot, seen: &mut Seen) {
    let ts = ZonedDateTime::now().strftime("%H:%M:%S").to_string();
    for line in changed_lines(snap, seen, &ts) {
        println!("{line}");
    }
}

/// 前回から変わった suite・job の表示行を返し、`seen` を更新する。
fn changed_lines(snap: &Snapshot, seen: &mut Seen, ts: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut app_count: HashMap<&str, usize> = HashMap::new();
    for suite in &snap.suites {
        let skey = match suite.run_id {
            Some(id) => SuiteKey::Run(id),
            None => {
                let n = app_count.entry(suite.app.as_str()).or_insert(0);
                *n += 1;
                SuiteKey::App(suite.app.clone(), *n)
            }
        };
        let slabel = render::suite_label(suite);
        if seen.insert((skey.clone(), None), slabel) != Some(slabel) {
            lines.push(format!("[{ts}] {} : {slabel}", render::suite_title(suite)));
        }
        // 同じ suite に同名の job があっても互いに上書きしないよう、出現順の番号をキーに加える。
        let mut job_count: HashMap<&str, usize> = HashMap::new();
        for job in &suite.jobs {
            let n = job_count.entry(job.name.as_str()).or_insert(0);
            *n += 1;
            let label = render::job_label(job);
            if seen.insert((skey.clone(), Some((job.name.clone(), *n))), label) != Some(label) {
                lines.push(format!("[{ts}]   {} : {label}", job.name));
            }
        }
    }
    lines
}

fn print_final(snap: &Snapshot, overall: Overall) {
    for line in render::failed_jobs(snap) {
        println!("失敗: {line}");
    }
    if let Some(note) = render::truncation_note(snap) {
        println!("{note}");
    }
    println!(
        "結論: {} ({} @ {})",
        overall.label(),
        snap.repo,
        render::short_sha(&snap.sha)
    );
}

// ---------------------------------------------------------------------------
// budget
// ---------------------------------------------------------------------------

pub fn budget(a: &BudgetArgs) -> Result<i32> {
    let limits = Client::new()?.rate_limits()?;
    if a.json {
        println!("{}", serde_json::to_string_pretty(&limits).unwrap_or_default());
        return Ok(exit::SUCCESS);
    }
    let now = Timestamp::now().as_second();
    for (name, res) in [
        ("REST (core)", &limits.core),
        ("GraphQL    ", &limits.graphql),
        ("search     ", &limits.search),
    ] {
        match res {
            Some(r) => println!("{}", budget_line(name, r, now)),
            None => println!("{name}  (情報なし)"),
        }
    }
    Ok(exit::SUCCESS)
}

fn budget_line(name: &str, r: &Resource, now: i64) -> String {
    let left = (r.reset - now).max(0);
    format!(
        "{name} 残り {:>5}/{:<5}  リセット {} (あと {})",
        r.remaining,
        r.limit,
        render::fmt_reset(r.reset),
        render::fmt_secs(left)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 対象の解決中のレート制限は待って再試行し期限を超えるなら諦める() {
        let limited = |secs| VigiliaError::RateLimited {
            retry_after: Some(Duration::from_secs(secs)),
            message: "m".into(),
        };
        let run = |secs: u64, other: bool| {
            let mut calls = 0;
            let r = retry_rate_limited(
                Instant::now(),
                Duration::from_secs(30),
                Duration::from_millis(1),
                || {
                    calls += 1;
                    match calls {
                        1 if other => Err(VigiliaError::Api("x".into())),
                        1 => Err(limited(secs)),
                        _ => Ok(()),
                    }
                },
            );
            (calls, r)
        };
        assert!(matches!(run(0, false), (2, Ok(()))));
        assert!(matches!(run(3600, false), (1, Err(VigiliaError::RateLimited { .. }))));
        assert!(matches!(run(0, true), (1, Err(VigiliaError::Api(_)))));
    }

    #[test]
    fn head起点の式だけを手元専用とみなす() {
        for s in ["HEAD", "head", "HEAD~1", "HEAD^", "HEAD@{1}", "HEAD:src", "@", "@~2", "@^", "@:src", "@{u}", "@@{u}"] {
            assert!(is_head_expression(s), "{s}");
        }
        for s in ["header-fix", "heads/foo", "HEAD-1", "HEAD@foo", "@foo", "@@foo", "@/foo", "main", "あいう", ""] {
            assert!(!is_head_expression(s), "{s}");
        }
    }

    #[test]
    fn 結論と終了コードの対応() {
        assert_eq!(overall_code(Overall::Success), 0);
        assert_eq!(overall_code(Overall::Failure), 1);
        assert_eq!(overall_code(Overall::Cancelled), 3);
        assert_eq!(overall_code(Overall::InProgress), 6);
        assert_eq!(overall_code(Overall::NoRuns), 7);
    }

    #[test]
    fn レート制限の待ち時間はretry_afterを尊重しintervalを下回らない() {
        let i = Duration::from_secs(20);
        assert_eq!(rate_wait(i, Some(Duration::from_secs(300))), Duration::from_secs(300));
        assert_eq!(rate_wait(i, Some(Duration::from_secs(3))), i);
        assert_eq!(rate_wait(i, None), i);
    }

    use crate::model::Suite;

    fn fetched(source: Source, status: &str, conclusion: Option<&str>) -> Fetched {
        let suites = if status.is_empty() {
            vec![]
        } else {
            vec![Suite {
                app: "GitHub Actions".into(),
                run_id: Some(1),
                status: status.into(),
                conclusion: conclusion.map(String::from),
                ..Default::default()
            }]
        };
        Fetched {
            snapshot: Snapshot {
                repo: "o/r".into(),
                sha: "abc".into(),
                suites,
                truncated: false,
                suites_truncated: false,
                cost: None,
            },
            source,
            age: Duration::from_secs(900),
            retry_after: Some(Duration::from_secs(60)),
            all_runs: None,
        }
    }

    fn run_info(workflow: &str, path: &str, event: &str) -> RunInfo {
        RunInfo {
            run_id: 1,
            run_number: None,
            run_attempt: None,
            workflow: Some(workflow.into()),
            workflow_path: Some(path.into()),
            event: Some(event.into()),
            status: "completed".into(),
            conclusion: Some("success".into()),
            created_at: None,
            url: None,
            head_sha: "abcdef0123456789".into(),
            branch: None,
        }
    }

    #[test]
    fn run未検出の文は絞り込みに合わない既存runを重複なく上限付きで挙げる() {
        let snap = fetched(Source::Api, "", None).snapshot;
        let mut runs = vec![
            run_info("CI", ".github/workflows/ci.yml", "push"),
            // 同じ (workflow, event) は 1 件にまとめる。
            run_info("CI", ".github/workflows/ci.yml", "push"),
            run_info("CI", ".github/workflows/ci.yml", "pull_request"),
        ];
        let m = no_runs_message(120, &snap, Some("workflow=nope.yml"), &runs);
        assert!(m.contains("120秒待っても"), "{m}");
        assert!(m.contains("workflow=nope.yml"), "{m}");
        assert!(m.contains("CI(.github/workflows/ci.yml, push)"), "{m}");
        assert!(m.contains("CI(.github/workflows/ci.yml, pull_request)"), "{m}");
        assert_eq!(m.matches("CI(.github/workflows/ci.yml, push)").count(), 1, "{m}");
        assert!(m.contains("--wait-for-runs"), "{m}");
        // 上限(10 件)を超えた分は「ほか N 件」にする。
        runs.extend((0..12).map(|i| run_info(&format!("W{i}"), &format!(".github/workflows/w{i}.yml"), "push")));
        let m = no_runs_message(120, &snap, Some("workflow=nope.yml"), &runs);
        assert!(m.contains("ほか 4 件"), "{m}");
        assert!(m.contains("W7("), "{m}");
        assert!(!m.contains("W8("), "{m}");
    }

    #[test]
    fn run未検出の文は他のrunが無ければrunsコマンドとwait_for_runsを示す() {
        let snap = fetched(Source::Api, "", None).snapshot;
        for (filter, all) in [(None, vec![]), (Some("workflow=x.yml"), vec![])] {
            let m = no_runs_message(30, &snap, filter, &all);
            assert!(m.contains("30秒待っても"), "{m}");
            assert!(m.contains("vigilia runs abc --repo o/r"), "{m}");
            assert!(m.contains("--wait-for-runs <秒>(今回 30)"), "{m}");
            assert!(m.contains("[skip ci]"), "{m}");
        }
        // 絞り込みなしで run が(このコミットに)あっても、絞り込みが無ければ原因の一覧は出さない。
        let m = no_runs_message(30, &snap, None, &[run_info("CI", "ci.yml", "push")]);
        assert!(!m.contains("このコミットにある run"), "{m}");
    }

    #[test]
    fn statusは古いキャッシュなら断面を出しても結論とせず終了コード5() {
        // 古いキャッシュが「成功」「失敗」「run なし」でも結論にしない(5 = 結論を得られなかった)。
        for (st, c) in [("COMPLETED", Some("SUCCESS")), ("COMPLETED", Some("FAILURE")), ("", None)] {
            let (_, code) = status_verdict(&fetched(Source::StaleCache, st, c), false).unwrap();
            assert_eq!(code, exit::RATE_LIMITED, "{st} {c:?}");
        }
        // 古くなければ従来どおり(キャッシュ命中・API は結論の終了コード)。
        let (o, code) = status_verdict(&fetched(Source::Cache, "COMPLETED", Some("SUCCESS")), false).unwrap();
        assert_eq!((o, code), (Overall::Success, 0));
        let (_, code) = status_verdict(&fetched(Source::Api, "", None), false).unwrap();
        assert_eq!(code, exit::NOT_FOUND);
    }

    #[test]
    fn status_jsonは古いキャッシュならoverallをnullにし生の値をstale_overallへ() {
        let args = TargetArgs {
            target: None,
            repo: None,
            ttl: 15,
            no_cache: false,
            workflow: Some("ci.yml".into()),
            event: None,
        };
        let f = fetched(Source::StaleCache, "COMPLETED", Some("SUCCESS"));
        let v = status_json(&f, Overall::Success, &args);
        assert!(v["overall"].is_null(), "{v}");
        assert_eq!(v["stale_overall"], "success");
        assert_eq!(v["source"], "stale-cache");
        // 通常時は従来の形のまま(stale_overall を足さない)。
        let f = fetched(Source::Cache, "COMPLETED", Some("SUCCESS"));
        let v = status_json(&f, Overall::Success, &args);
        assert_eq!(v["overall"], "success");
        assert!(v.get("stale_overall").is_none(), "{v}");
        assert_eq!(v["source"], "cache");
    }

    #[test]
    fn runsは切り捨てがあれば一致0件を未検出とせずエラーにする() {
        let mut f = fetched(Source::Api, "COMPLETED", Some("SUCCESS"));
        assert!(truncated_no_match_error(&f.snapshot).is_none());
        f.snapshot.suites_truncated = true;
        match truncated_no_match_error(&f.snapshot) {
            Some(e @ VigiliaError::Api(_)) => assert_eq!(e.exit_code(), exit::ERROR),
            other => panic!("Api エラーのはず: {other:?}"),
        }
    }

    #[test]
    fn watchは古いキャッシュの間は終端も未検出も確定させない() {
        let w = Duration::from_secs(120);
        let late = Duration::from_secs(600);
        // 終端の結論(成功・失敗)でも、古いキャッシュなら待って再取得する。
        for c in ["SUCCESS", "FAILURE", "CANCELLED"] {
            let f = fetched(Source::StaleCache, "COMPLETED", Some(c));
            assert_eq!(watch_step(&f, false, late, w).unwrap(), WatchStep::StaleWait, "{c}");
        }
        // run なしの期限(--wait-for-runs)切れも、古いキャッシュでは確定させない。
        let f = fetched(Source::StaleCache, "", None);
        assert_eq!(watch_step(&f, false, late, w).unwrap(), WatchStep::StaleWait);
        // 古くなければ従来どおり確定する。
        let f = fetched(Source::Api, "COMPLETED", Some("SUCCESS"));
        assert_eq!(watch_step(&f, false, late, w).unwrap(), WatchStep::Finish(Overall::Success));
        let f = fetched(Source::Cache, "", None);
        assert_eq!(watch_step(&f, false, late, w).unwrap(), WatchStep::NoRunsExpired);
        assert_eq!(watch_step(&f, false, Duration::from_secs(5), w).unwrap(), WatchStep::Poll);
        let f = fetched(Source::Api, "IN_PROGRESS", None);
        assert_eq!(watch_step(&f, false, late, w).unwrap(), WatchStep::Poll);
    }

    #[test]
    fn 期限までの残りが最小間隔未満なら追加取得しない() {
        let i = Duration::from_secs(20);
        let lim = Duration::from_secs(100);
        // 残りが十分あれば interval(残りが短ければ残りまで)待つ。
        assert_eq!(next_poll_wait(Duration::from_secs(10), lim, i), Some(i));
        assert_eq!(
            next_poll_wait(Duration::from_secs(85), lim, i),
            Some(Duration::from_secs(15))
        );
        // 残りちょうど 5 秒は取得してよい(取得間隔が 5 秒以上になる)。
        assert_eq!(
            next_poll_wait(Duration::from_secs(95), lim, i),
            Some(Duration::from_secs(5))
        );
        // 残りが 5 秒未満・期限超過なら取得しない(5 秒未満の間隔で API を叩かない)。
        assert_eq!(next_poll_wait(Duration::from_millis(95_001), lim, i), None);
        assert_eq!(next_poll_wait(Duration::from_secs(100), lim, i), None);
        assert_eq!(next_poll_wait(Duration::from_secs(500), lim, i), None);
        // --wait 0(1 回だけ取得)でも追加取得しない。
        assert_eq!(next_poll_wait(Duration::ZERO, Duration::ZERO, i), None);
    }

    fn suite(app: &str, run_id: Option<u64>, job: &str) -> Suite {
        Suite {
            app: app.into(),
            run_id,
            status: "IN_PROGRESS".into(),
            jobs: vec![crate::model::Job {
                name: job.into(),
                status: "IN_PROGRESS".into(),
                conclusion: None,
                url: None,
                started_at: None,
                completed_at: None,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn suiteの数が増減して位置がずれても変化の無いjobを再表示しない() {
        let snap = |suites: Vec<Suite>| Snapshot {
            repo: "o/r".into(),
            sha: "abc".into(),
            suites,
            truncated: false,
            suites_truncated: false,
            cost: None,
        };
        let mut seen = Seen::new();
        let first = snap(vec![suite("GitHub Actions", Some(1), "build"), suite("GitHub Actions", Some(2), "test")]);
        assert_eq!(changed_lines(&first, &mut seen, "t").len(), 4);
        // 先頭に新しい run が増えて既存の suite の位置がずれても、新しい suite の 2 行だけが出る。
        let second = snap(vec![
            suite("GitHub Actions", Some(3), "lint"),
            suite("GitHub Actions", Some(1), "build"),
            suite("GitHub Actions", Some(2), "test"),
        ]);
        assert_eq!(changed_lines(&second, &mut seen, "t").len(), 2);
        assert!(changed_lines(&second, &mut seen, "t").is_empty());
        // run id が無い suite は app ごとの出現順で追う。
        let third = snap(vec![suite("Other", None, "j"), suite("Other", None, "k")]);
        assert_eq!(changed_lines(&third, &mut seen, "t").len(), 4);
        assert!(changed_lines(&third, &mut seen, "t").is_empty());
        // 同じ suite に同名で状態の違う job があっても、2 回目以降は再表示しない。
        let mut dup = suite("GitHub Actions", Some(9), "test");
        let mut second_job = dup.jobs[0].clone();
        second_job.status = "COMPLETED".into();
        second_job.conclusion = Some("FAILURE".into());
        dup.jobs.push(second_job);
        let fourth = snap(vec![dup]);
        assert_eq!(changed_lines(&fourth, &mut seen, "t").len(), 3);
        assert!(changed_lines(&fourth, &mut seen, "t").is_empty());
    }
}
