# R2 の配置と GitHub・Cloudflare の設定

[release-process.md](release-process.md) の詳細。

- R2 の置き場: `<版>/vigilia-<版>-<ターゲット>.zip`（Windows）・`.tar.gz`（macOS / Linux）と `.sha256`（版付き・不変・`public, max-age=31536000, immutable`）、最後に `latest.json`（固定名・`no-cache, must-revalidate`、形式は `scripts/Publish-R2.ps1` の冒頭を参照）。版付きは新規作成のみで、同内容なら成功・別内容なら失敗する。公開 URL から取り直して照合してから `latest.json` を置く。公開中の `latest.json` がより新しい版なら更新しない。
- GitHub の設定: Environment `release`（許可 ref は版タグ `v[0-9]*.[0-9]*.[0-9]*`（type: tag）だけ、承認者なし）に Secrets `SIGILUNE_EMAIL` / `SIGILUNE_TOTP_URI`（署名）と `CLOUDFLARE_API_TOKEN`（配信。R2 の書込みとキャッシュ purge 権限）を置く。Secrets は sign-windows の署名 step と publish の配信 step にだけ渡し、build・梱包・検証 step には渡さない。Cloudflare のアカウント ID は秘密ではなく `Publish-R2.ps1` の既定値に持つ。
- Cloudflare 側: R2 バケット `vigilia-updates` を作り、カスタムドメイン `vigilia.kagayoi.com`（zone `kagayoi.com`）を割り当てる。
