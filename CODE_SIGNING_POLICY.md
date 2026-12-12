# Code Signing Policy

This document describes the code signing policy for **Kasumi** (`https://github.com/misty-swan/kasumi`).

## Overview

Kasumi intends to use free code signing provided by [SignPath.io](https://signpath.io/), with a certificate issued by the [SignPath Foundation](https://signpath.org/), for official Windows release artifacts distributed through GitHub Releases.

## Scope of Signed Artifacts

Only release artifacts built cleanly from tagged commits (`v*`) on GitHub-hosted runners (`windows-latest`) in `.github/workflows/build-windows.yml` are eligible for signing:

- `kasumi.exe` (included in `kasumi-windows-x86_64.zip`)
- `kasumi-setup-x86_64.exe` (Windows installer built with Inno Setup)

Pull request builds and ad-hoc local builds are never signed.

## Team Roles

- **Committers / Maintainers:** [`@misty-swan`](https://github.com/misty-swan)
- **Reviewers & Approvers:** [`@misty-swan`](https://github.com/misty-swan)

All release signing requests are triggered exclusively by GitHub Actions on official release tags and verified against the repository's build provenance.

## Privacy Policy

Kasumi is a local-first application launcher designed with strict privacy boundaries:

- It does **not** collect, transmit, or share any telemetry, analytics, search queries, usage statistics, or personal data over the network.
- Application index metadata, icon caches, and local launch-frequency records (Frecency / Query Affinity) are stored exclusively on the user's local machine under `%LOCALAPPDATA%\kasumi\` and `%APPDATA%\kasumi\`.
- The **only** outbound network request made by Kasumi is checking GitHub Releases (`https://api.github.com/repos/misty-swan/kasumi/releases/latest`) for newer versions (and downloading verified official release assets from `https://github.com/misty-swan/kasumi/releases/` when the user initiates an update). Automatic update checks can be completely disabled by setting `check_updates = false` in `config.toml`.

---

# コード署名ポリシー（日本語要約）

Kasumi の公式 Windows リリース配布物（`kasumi.exe` および `kasumi-setup-x86_64.exe`）は、GitHub-hosted runner 上でタグ（`v*`）からビルドされた成果物のみを対象とし、SignPath Foundation の OSS 向け無料コード署名を利用する方針です。Kasumi はテレメトリ・検索履歴・個人情報の外部送信を一切行わず、外部通信は GitHub Releases の新バージョン確認および自己更新アセット取得（`config.toml` の `check_updates = false` で完全無効化可能）のみに限定されています。
