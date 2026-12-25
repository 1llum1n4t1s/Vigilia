//! 監視対象(run id / sha)とリポジトリ指定の解釈・検証。

use crate::error::{Result, VigiliaError};
use std::process::Command;

/// 監視対象。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// GitHub Actions の workflow run ID(databaseId)。
    Run(u64),
    /// コミット SHA(短縮可。小文字へ正規化済み)。
    Sha(String),
    /// ブランチ名(`runs` 専用。先頭コミットを GraphQL で解決する)。
    Branch(String),
}

impl Target {
    /// GraphQL の `object(expression:)` に渡す式。ブランチは同名タグと衝突しないよう
    /// 完全な ref 名にする。
    pub fn expression(&self) -> String {
        match self {
            Target::Sha(s) => s.clone(),
            Target::Branch(b) if b.starts_with("refs/") => b.clone(),
            Target::Branch(b) => format!("refs/heads/{b}"),
            Target::Run(id) => id.to_string(),
        }
    }
}

/// `runs` 用の対象解釈。`HEAD`・SHA・ブランチ名を受け付け、run id は受け付けない。
/// SHA として読める文字列(16 進 7〜40 桁)は SHA を優先する。
/// 数字だけでも run id として大きすぎる(u64 に収まらない)40 桁以下のものは SHA として扱う。
/// 数字だけの 41 桁以上は SHA でも run id でもないため、ブランチ名として扱う。
pub fn parse_runs_target(input: &str) -> Result<Target> {
    let s = input.trim();
    if s.is_empty() {
        return Err(VigiliaError::Usage("対象が空です".into()));
    }
    if s.eq_ignore_ascii_case("HEAD") {
        return resolve_head("runs");
    }
    match classify(s) {
        Ok(Target::Run(_)) => Err(VigiliaError::Usage(
            "runs は run id を指定できません。コミット SHA・HEAD・ブランチ名を指定してください".into(),
        )),
        Ok(t) => Ok(t),
        Err(_) => {
            // git の ref 名として明らかに不正なものだけ弾く(最終的な解決は GitHub が行う)。
            let bad = s.starts_with('-')
                || s.contains("..")
                || s.chars().any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c));
            if bad {
                return Err(VigiliaError::Usage(format!(
                    "対象 '{s}' を解釈できません。SHA・HEAD・ブランチ名を指定してください"
                )));
            }
            Ok(Target::Branch(s.to_string()))
        }
    }
}

/// 数字のみで 9 桁以上なら run id とみなす(u64 に収まらない 40 桁以下は SHA)。
/// 現在の run id は 11 桁前後で、全桁が数字の短縮 SHA(7〜8 桁)と衝突しにくい境界。
const RUN_ID_MIN_DIGITS: usize = 9;

/// `watch` / `status` の対象の解釈結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetSpec {
    /// run id / SHA / HEAD として確定した対象。
    Ready(Target),
    /// タグ・ブランチ・rev など、コミットへの解決が要る式。
    Rev(String),
}

/// 文字列を対象へ分類する。`HEAD` はカレントの git から解決する。
/// run id・SHA・HEAD のどれでもないものは、解決が要る式(`Rev`)として返す。
pub fn parse_target(cmd: &str, input: &str) -> Result<TargetSpec> {
    let s = input.trim();
    if s.is_empty() {
        return Err(VigiliaError::Usage("対象が空です".into()));
    }
    if s.eq_ignore_ascii_case("HEAD") {
        return resolve_head(cmd).map(TargetSpec::Ready);
    }
    match classify_opt(s)? {
        Some(t) => Ok(TargetSpec::Ready(t)),
        None => {
            if s.starts_with('-') || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(VigiliaError::Usage(format!(
                    "対象 '{s}' を解釈できません。run id・SHA・HEAD・タグ・ブランチ名のいずれかを指定してください"
                )));
            }
            Ok(TargetSpec::Rev(s.to_string()))
        }
    }
}

fn classify(s: &str) -> Result<Target> {
    classify_opt(s)?.ok_or_else(|| {
        VigiliaError::Usage(format!(
            "対象 '{s}' を解釈できません。run id(数字 9 桁以上)か SHA(16 進 7〜40 桁)、または HEAD を指定してください"
        ))
    })
}

/// run id / SHA として読めれば `Some`、読めなければ `None`(解決候補)。
/// run id として大きすぎる数字だけの文字列はエラーのまま。
fn classify_opt(s: &str) -> Result<Option<Target>> {
    let is_hex_sha = (7..=40).contains(&s.len()) && s.chars().all(|c| c.is_ascii_hexdigit());
    if s.chars().all(|c| c.is_ascii_digit()) && s.len() >= RUN_ID_MIN_DIGITS {
        match s.parse::<u64>() {
            Ok(id) => return Ok(Some(Target::Run(id))),
            // u64 に収まらない数字だけの文字列は run id になり得ない。40 桁以下なら SHA として扱う。
            Err(_) if is_hex_sha => return Ok(Some(Target::Sha(s.to_string()))),
            Err(_) => return Err(VigiliaError::Usage(format!("run id が大きすぎます: {s}"))),
        }
    }
    if is_hex_sha {
        return Ok(Some(Target::Sha(s.to_ascii_lowercase())));
    }
    Ok(None)
}

/// `--repo` 付け忘れ時に示す実行例。対象を省略したときは HEAD。
pub fn repo_example(cmd: &str, target: Option<&str>) -> String {
    format!("vigilia {cmd} {} --repo OWNER/REPO", target.unwrap_or("HEAD"))
}

fn resolve_head(cmd: &str) -> Result<Target> {
    let example = repo_example(cmd, Some("<SHA>"));
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .map_err(|e| {
            VigiliaError::Usage(format!(
                "git を実行できません: {e}。SHA と --repo を指定してください(例: {example})"
            ))
        })?;
    if !out.status.success() {
        return Err(VigiliaError::Usage(format!(
            "HEAD を解決できません(git リポジトリ内ではありません)。リポジトリのフォルダーで実行するか、SHA と --repo を指定してください(例: {example})"
        )));
    }
    classify(String::from_utf8_lossy(&out.stdout).trim())
}

/// 手元の git で、式をコミット SHA(40 桁)へ解決する。解決できなければ None。
pub fn rev_parse_commit(s: &str) -> Option<String> {
    let out = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{s}^{{commit}}"))
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    match commit_target(&String::from_utf8_lossy(&out.stdout))? {
        Target::Sha(sha) => Some(sha),
        _ => None,
    }
}

/// コミット ID(40 桁の 16 進)を `Target::Sha` にする。それ以外は None。
pub fn commit_target(oid: &str) -> Option<Target> {
    match classify_opt(oid.trim()) {
        Ok(Some(Target::Sha(sha))) if sha.len() == 40 => Some(Target::Sha(sha)),
        _ => None,
    }
}

/// `OWNER/REPO` 形式を検証して (owner, repo) を返す。
pub fn parse_repo(s: &str) -> Result<(String, String)> {
    let bad = || VigiliaError::Usage(format!("--repo は OWNER/REPO 形式で指定してください: '{s}'"));
    let (owner, repo) = s.trim().split_once('/').ok_or_else(bad)?;
    let valid = |p: &str| {
        !p.is_empty()
            && p.len() <= 100
            && p
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    };
    if !valid(owner) || !valid(repo) || repo.contains('/') {
        return Err(bad());
    }
    Ok((owner.to_string(), repo.to_string()))
}

/// git の remote URL(SSH / HTTPS)から github.com の (owner, repo) を取り出す。
/// ホストは `github.com` と、ポート 443 の SSH 用の `ssh.github.com` だけを受け付ける。
pub fn parse_github_remote(url: &str) -> Option<(String, String)> {
    let url = url.trim();
    // scp 風: git@github.com:owner/repo.git(ユーザー名は省略や org-123@ などもある)
    // URL 風: ssh://git@github.com/owner/repo.git, https://github.com/owner/repo(.git)
    let (host, path) = match url.split_once("://") {
        // ホストとパスへ分割してから userinfo を除く(パス中の `@` をホストの区切りと誤認しない)。
        // ポート指定(ssh://...:22)は無視する。
        Some((_, rest)) => {
            let (authority, path) = rest.split_once('/')?;
            let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
            (host.split(':').next().unwrap_or(host), path)
        }
        None => {
            let (host, path) = url.split_once(':')?;
            (host.rsplit_once('@').map_or(host, |(_, h)| h), path)
        }
    };
    // `ssh.github.com`(ポート 443 の SSH。例: ssh://git@ssh.github.com:443/o/r.git)は
    // github.com への SSH 接続の別口なので github.com として扱う。GitHub Enterprise は対象外。
    if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("ssh.github.com") {
        return None;
    }
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, repo) = path.split_once('/')?;
    parse_repo(&format!("{owner}/{repo}")).ok()
}

/// カレントディレクトリの git の github.com の remote を (owner, repo) で列挙する(origin が先頭)。
/// git を実行できない・git リポジトリ内でないときは使用エラー(文末に案内は付かない)。
pub fn github_remotes() -> Result<Vec<(String, String)>> {
    let remotes = Command::new("git")
        .args(["remote"])
        .output()
        .map_err(|e| VigiliaError::Usage(format!("git を実行できません: {e}")))?;
    if !remotes.status.success() {
        return Err(VigiliaError::Usage(
            "git リポジトリ内ではないためリポジトリを推定できません".into(),
        ));
    }
    let names = String::from_utf8_lossy(&remotes.stdout).to_string();
    // origin を最優先、無ければ列挙順。
    let mut ordered: Vec<&str> = names.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    ordered.sort_by_key(|n| if *n == "origin" { 0 } else { 1 });
    let mut found = Vec::new();
    for name in ordered {
        let out = Command::new("git").args(["remote", "get-url", name]).output();
        if let Ok(out) = out
            && out.status.success()
            && let Some(r) = parse_github_remote(&String::from_utf8_lossy(&out.stdout))
        {
            found.push(r);
        }
    }
    Ok(found)
}

/// カレントディレクトリの git remote から github.com のリポジトリを推定する。
/// `cmd` / `target` は `--repo` の実行例を作るために使う。
pub fn infer_repo(cmd: &str, target: Option<&str>) -> Result<(String, String)> {
    let example = repo_example(cmd, target);
    let hint = if cmd == "runs" {
        format!("--repo OWNER/REPO を指定してください(例: {example})")
    } else {
        format!("--repo OWNER/REPO を指定してください(例: {example}。run id のときは不要)")
    };
    let remotes = github_remotes().map_err(|e| match e {
        VigiliaError::Usage(m) => VigiliaError::Usage(format!("{m}。{hint}")),
        e => e,
    })?;
    remotes.into_iter().next().ok_or_else(|| {
        VigiliaError::Usage(format!("github.com の remote が見つかりません。{hint}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 対象の分類() {
        assert_eq!(
            classify("43778559656").unwrap(),
            Target::Run(43778559656)
        );
        assert_eq!(
            classify("E8C8BB3").unwrap(),
            Target::Sha("e8c8bb3".into())
        );
        // 数字のみ: 8 桁は短縮 SHA、9 桁は run id。
        assert_eq!(classify("12345678").unwrap(), Target::Sha("12345678".into()));
        assert_eq!(classify("123456789").unwrap(), Target::Run(123456789));
        // 16 進: 6 桁は短すぎ、7 桁と 40 桁は SHA、41 桁は長すぎ。
        assert!(classify("abcdef").is_err());
        assert_eq!(classify("abcdef0").unwrap(), Target::Sha("abcdef0".into()));
        assert!(classify(&"a".repeat(40)).is_ok());
        assert!(classify(&"a".repeat(41)).is_err());
        assert!(classify("xyz").is_err());
        // 数字だけで u64 に収まらない 40 桁以下は SHA、41 桁以上は従来どおりエラー(`runs` ではブランチ扱い)。
        let long = "1".repeat(30);
        assert_eq!(classify(&long).unwrap(), Target::Sha(long.clone()));
        assert_eq!(parse_runs_target(&long).unwrap(), Target::Sha(long));
        assert!(classify(&"1".repeat(41)).is_err());
    }

    #[test]
    fn sha_run_id以外は解決候補になり大きすぎるrun_idはエラーのまま() {
        assert_eq!(classify_opt("v1.0.5").unwrap(), None);
        assert_eq!(classify_opt("origin/main").unwrap(), None);
        assert_eq!(classify_opt("main").unwrap(), None);
        assert_eq!(classify_opt("abcdef").unwrap(), None);
        assert_eq!(classify_opt("43778559656").unwrap(), Some(Target::Run(43778559656)));
        assert_eq!(classify_opt("E8C8BB3").unwrap(), Some(Target::Sha("e8c8bb3".into())));
        // 数字だけで 41 桁以上は run id として大きすぎるためエラー(解決候補にしない)。
        assert!(classify_opt(&"1".repeat(41)).is_err());
        assert_eq!(classify_opt(&"9".repeat(20)).unwrap(), Some(Target::Sha("9".repeat(20))));
    }

    #[test]
    fn remote_url解析() {
        let want = Some(("o".to_string(), "r".to_string()));
        assert_eq!(parse_github_remote("git@github.com:o/r.git"), want);
        assert_eq!(parse_github_remote("https://github.com/o/r"), want);
        assert_eq!(parse_github_remote("https://github.com/o/r.git/"), want);
        assert_eq!(parse_github_remote("https://user:tok@github.com/o/r.git"), want);
        assert_eq!(parse_github_remote("ssh://git@github.com:22/o/r.git"), want);
        // ポート 443 の SSH(ssh.github.com)も github.com として受理する。
        assert_eq!(parse_github_remote("ssh://git@ssh.github.com:443/o/r.git"), want);
        assert_eq!(parse_github_remote("ssh://git@SSH.GitHub.com:443/o/r"), want);
        // scp 形式の ssh.github.com も受理する。
        assert_eq!(parse_github_remote("git@ssh.github.com:o/r.git"), want);
        assert_eq!(parse_github_remote("git@ssh.github.example.com:o/r.git"), None);
        // scp 形式のユーザー名は git 以外や省略もあり、ホストの大文字小文字は区別しない。
        assert_eq!(parse_github_remote("org-123@github.com:o/r.git"), want);
        assert_eq!(parse_github_remote("github.com:o/r"), want);
        assert_eq!(parse_github_remote("git@GitHub.com:o/r.git"), want);
        assert_eq!(parse_github_remote("git@evilgithub.com:o/r.git"), None);
        assert_eq!(parse_github_remote("C:\\repos\\o\\r"), None);
        // 別ホスト(GitHub Enterprise・似た名前)は受理しない。
        assert_eq!(parse_github_remote("https://example.com/x@github.com/o/r.git"), None);
        assert_eq!(parse_github_remote("ssh://git@ssh.github.example.com:443/o/r.git"), None);
        assert_eq!(parse_github_remote("ssh://git@evilgithub.com/o/r.git"), None);
        assert_eq!(parse_github_remote("https://gitlab.com/o/r.git"), None);
        assert_eq!(parse_github_remote("not a url"), None);
    }

    #[test]
    fn runs対象はshaとブランチを受け付けrun_idは拒否する() {
        assert_eq!(
            parse_runs_target("E8C8BB3").unwrap(),
            Target::Sha("e8c8bb3".into())
        );
        assert_eq!(
            parse_runs_target("release/1.0.1").unwrap(),
            Target::Branch("release/1.0.1".into())
        );
        assert_eq!(parse_runs_target("main").unwrap(), Target::Branch("main".into()));
        // 9 桁以上の数字だけは run id なので拒否、8 桁は短縮 SHA。
        assert!(parse_runs_target("123456789").is_err());
        assert!(parse_runs_target("12345678").is_ok());
        assert!(parse_runs_target("-x").is_err());
        assert!(parse_runs_target("a..b").is_err());
        assert!(parse_runs_target("a b").is_err());
        assert!(parse_runs_target("").is_err());
    }

    #[test]
    fn ブランチは完全なref名で解決する() {
        assert_eq!(
            Target::Branch("main".into()).expression(),
            "refs/heads/main"
        );
        assert_eq!(
            Target::Branch("refs/heads/x".into()).expression(),
            "refs/heads/x"
        );
        assert_eq!(Target::Sha("abc1234".into()).expression(), "abc1234");
    }
}
