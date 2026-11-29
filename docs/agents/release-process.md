# リリースと配信

[AGENTS.md](../../AGENTS.md) の詳細。

配布は Cloudflare R2（バケット `vigilia-updates`、公開 URL https://vigilia.kagayoi.com）だけで、GitHub Release は使わない。

- ターゲット・CRT 静的リンク・ターゲット表を揃える箇所は [release-targets.md](release-targets.md)、R2 の配置・Secrets・Cloudflare の設定は [r2-publishing.md](r2-publishing.md)。
- 手順: main のコミットに軽量タグ `v<版>` を付けて push する（タグと `Cargo.toml` の版は一致させる。版を上げるのは `/vava`）。`.github/workflows/release.yml` が guard → build（4 ターゲット）→ sign-windows → publish の順で動き、R2 へ配信する。同じタグでの再実行だけ workflow_dispatch を使う（`gh workflow run release.yml --ref v<版>`）（`skip_upload` で配信なしの通し確認もできる）。
- 同時実行: `release.yml` の concurrency は repo 全体で `group: release`（`cancel-in-progress: false`）。別のタグが並走しても `latest.json` を取り合って後退させない。ただし、同じ group で**待機中**の run は、後続の run が待機に入ると GitHub に取り消される（実行中の run は中断されない）。実行中に版タグを続けて2つ以上 push すると、間の版は配信されず cancelled になる。取り消された版は `gh workflow run release.yml --ref v<版>` で配信し直す。版タグは前の配信の完了を待ってから push する。
- `install.ps1` は例外として、コメントも文字列も ASCII（英語）だけで書く。保存して Windows PowerShell 5.1 で実行されると、BOM なし UTF-8 を ANSI(CP932) として読み、日本語が改行を巻き込んで構文が壊れるため（`tests/Test-Install.ps1` が ASCII であることと 5.1 での実行を確かめる）。
- Linux の glibc: build ジョブが `objdump -T` で要求する glibc のシンボル版をログに残すだけで、下限は保証しない（配布物は ubuntu-24.04 でビルド）。`install.sh` は配置前に展開した `vigilia --version` を実行し、動かなければ置き換えない。
- テスト: `ci.yml` が全 OS で `tests/Test-Install.ps1`（Windows では `install.ps1` と Windows PowerShell 5.1 も）を実行し、`release.yml` の Linux x64 build が `cargo test --locked` を通す。
- 署名: Windows の exe だけ、CI 内で Sigilune（Certum のクラウド鍵）が署名し、署名者 CN を検証する。macOS は公証なしで、リンカーの ad-hoc 署名を `codesign --verify` で確かめるまで。
- `install.ps1` / `install.sh` / `scripts/Publish-R2.ps1` / `scripts/R2*` / `tests/Test-Install.ps1` を変えたら `pwsh -NoProfile -File tests/Test-Install.ps1` を通す（R2 にも Certum にも接続しない）。`R2Transfer.Core.cs` と `R2Distribution.Common.ps1` は Sigilune・Edictora・Skilvella と共通の同梱コピーなので、片方だけ直さない。
- `release.yml` の配信 step で `$LASTEXITCODE` を見ない。`Publish-R2.ps1` は失敗を例外だけで知らせるので、`$LASTEXITCODE` を判定に使わない（成功時は 0 へ戻す）。
- 配布物のビルドはキャッシュを使わない（`ci.yml` と違い rust-cache を付けない）。再ビルドは同じ版でもバイト列が変わるため、配信済みの版を別のビルドで上書きしようとすると失敗する。配信だけやり直すときは publish ジョブだけを再実行する。
