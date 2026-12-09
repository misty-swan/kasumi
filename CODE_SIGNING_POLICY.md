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

Kasumi is a completely offline, local-only application launcher:

- It does **not** collect, transmit, or share any telemetry, analytics, usage statistics, or personal data over the network.
- Application index metadata, icon caches, and local launch-frequency records (Frecency) are stored exclusively on the user's local machine under `%LOCALAPPDATA%\kasumi\` and `%APPDATA%\kasumi\`.
- It makes **zero** outbound network requests during normal operation.

---

# コード署名ポリシー（日本語要約）

Kasumi の公式 Windows リリース配布物（`kasumi.exe` および `kasumi-setup-x86_64.exe`）は、GitHub-hosted runner 上でタグ（`v*`）からビルドされた成果物のみを対象とし、SignPath Foundation の OSS 向け無料コード署名を利用する方針です。Kasumi は完全にローカル完結で動作し、テレメトリや個人情報の外部送信は一切行いません。
