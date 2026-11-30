# 開発引き継ぎ

一時的な進捗と次の工程を記録する。永続的なルールは [AGENTS.md](../AGENTS.md) を参照する。工程が進んだらこの文書を更新する。

## 現在の状態（2026-11-30）

- ブランチ `feature/notion-sync`、HEAD `d706e8680f8aea812edb3af8f58b201d361b9434`（`feat(todoist): guard backup restoration and safely cancel restores`）。
- Phase 3E-5B-3C-3 まで完了。開発環境を macOS（Codex）から Windows 11（Claude Code）へ移行した。
- 現行の版: 計画ハッシュ `todoist-integrated-v5`、通常承認 `integrated-sync-v3`、復旧承認 `integrated-sync-v2`、Todoist StateStore schema v2。コードの定数（`src/todoist_sync/integrated.rs`、`src/todoist_sync/integrated/execution/preview.rs`、`src/todoist_sync/state.rs`）と一致することを確認済み。LMS 用 DB の schema v3（`src/persistence.rs`）は別物。

## 実装済み

Notion スナップショット取得、Todoist API クライアント、メタデータ同期、双方向完了同期、方向別の書き込み・復旧承認、計画ハッシュによる適用保護、SQLite StateStore、プロセス強制終了・SQLite COMMIT 失敗・hot rollback journal からの復旧、復旧候補の選択と上限判定、未解決意図の隔離、意図の読み取り専用調査（`--status --intent`）、成功受領済み `needs_review` の読み戻し、管理されたバックアップ復元（`--begin-restore`）、元 DB への復帰（`--cancel-restore`）。

仕様は [TODOIST-SYNC-CLI.md](TODOIST-SYNC-CLI.md)、[TODOIST-COMPLETION-SYNC.md](TODOIST-COMPLETION-SYNC.md)、[TODOIST-STATE-RECOVERY.md](TODOIST-STATE-RECOVERY.md) を参照する。

### Todoist 同期の主要モジュール

| 場所 | 責務 |
| --- | --- |
| `src/todoist/` | Todoist API クライアントとモデル |
| `src/notion/` | Notion の読み取り、スナップショット、Completion Writer |
| `src/todoist_sync/plan.rs`・`mapping.rs` | メタデータ計画と Notion → Todoist の変換 |
| `src/todoist_sync/completion/` | 完了観測、三者比較、両方向の完了適用 |
| `src/todoist_sync/integrated/` | 統合計画、プレビュー・ハッシュ、適用、復旧選択、隔離 |
| `src/todoist_sync/state/` | StateStore（Writer lock、schema、意図、基準、復元・取り消し） |
| `src/cli/todoist.rs`・`src/cli/todoist/` | `sync todoist` CLI、承認ファイル、設定 |
| `src/todoist_sync/process_checkpoint.rs` | テスト専用の障害注入点（子プロセスの強制終了用） |

## 最新の検証結果

| 環境 | フェーズ | 結果 |
| --- | --- | --- |
| macOS（Apple M2、Rust 1.97.1） | 5B-3C-3 | 通常版866件成功、全機能版920件成功、各4件 ignored（単独実行の件数）。既定並列と4スレッド反復で低頻度の `Busy`（5B-3C-2 は通常版、5B-3C-3 は全機能版で発生）。両構成の Clippy・fmt・`git diff --check` 成功 |
| Windows | 5B-2R | 通常版820件成功・1件 ignored、全機能版875件成功・1件 ignored。それ以降のフェーズは未検証 |

詳細は [TODOIST-STATE-RECOVERY.md の Phase 3E-5C 引き継ぎ](TODOIST-STATE-RECOVERY.md#phase-3e-5c-への-macos-並列テスト引き継ぎ) を参照する。

## 未解決の問題

- **macOS 並列テストの `State(Busy)`**。`Scenario::writer` から呼ぶ `open_writer` で低頻度に失敗する。単独実行では再現しない。`acquire_lock` の `try_lock` 競合（`WouldBlock`）と SQLite の `DatabaseBusy`／`DatabaseLocked` がどちらも `StateError::Busy` に集約されるため（`src/todoist_sync/state.rs`）、発生元は未判別。子プロセス生成時の Writer lock FD 継承は仮説で、観測されていない。ロック条件・再試行・`busy_timeout` は変更していない。失敗テスト名と実行条件は上記の引き継ぎ節にある。

## OS ごとの未検証事項

| OS | 未検証 |
| --- | --- |
| Windows | 5B-3A 以降の全件回帰（意図調査、`needs_review` 読み戻し、隔離、バックアップ復元・取り消し、強制終了・排他の子プロセス試験）。`MoveFileExW`（書き抜き・置換）による原子的移動の実機動作。並列実行時の `Busy` の有無 |
| macOS | `Busy` の原因と修正 |
| Linux | 全件回帰、復元・取り消し、強制終了、排他 |
| 全 OS | 物理的な電源断とストレージ媒体の永続性 |

## 次の工程

1. **Phase 3E-5W**：Windows 移行後のベースライン検証（下記）
2. Phase 3E-5C-1A：macOS `State(Busy)` の原因調査（`try_lock` と SQLite の区別、子プロセスの開始・終了時刻との照合）
3. Phase 3E-5C-1B：原因に応じた修正
4. Phase 3E-5C-2：別プロセス間の CLI 排他
5. Phase 3E-5C-3：外部変更・計画失効・競合保護
6. Phase 3E-5D：実環境での所有権保護
7. Phase 3E-5E：性能測定・API 要求数の改善
8. Phase 3E-5F：最終レビュー
9. Phase 3E-6：本番接続
10. Phase 4：取得要求の制御／Phase 5：Linux・VPN 対応／Phase 6：Notion ボタン連携／Phase 7：自宅サーバー運用

## Phase 3E-5W：Windows ベースライン検証

### 必要な環境

| 項目 | 2026-11-30 の確認値 |
| --- | --- |
| Rust | stable-x86_64-pc-windows-msvc、rustc・cargo 1.97.1（MSRV は `Cargo.toml` の 1.89） |
| Clippy・rustfmt | clippy 0.1.97、rustfmt 1.9.0 |
| MSVC Build Tools | 必須（未確認。前回記録は VS Build Tools 17.14、MSVC 14.44） |
| Node.js | v24.12.0（frontend テスト用） |
| WebView2 | Tauri の build・smoke を行う場合のみ |
| Python | 3.14.4。`tests/test_recurring_runner.py` は `fcntl` を使うため Windows では実行不可 |

crates のキャッシュは存在する。`--offline` で解決できない場合は依存の取得（crates.io への接続）が必要なので、実行前に承認を得る。

### 手順（リポジトリ root、PowerShell）

状態とツールチェーンを記録する。

```powershell
git rev-parse HEAD
git status --short --branch
rustc -vV
cargo -V
```

core の静的チェック:

```powershell
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --all-targets --all-features -- -D warnings
```

core の全件回帰（既定並列）。成功・失敗・ignored の件数と失敗テスト名を記録する:

```powershell
cargo test --locked
cargo test --locked --all-features
```

Todoist 関連の重点反復（macOS と同じ4スレッド条件、各5回）。macOS の重点反復（通常版55件・全機能版60件）で使ったフィルタは記録がないため、ここでは範囲を広めにとる:

```powershell
cargo test --locked todoist -- --test-threads=4
cargo test --locked --all-features todoist -- --test-threads=4
```

最後に作業ツリーを確認する:

```powershell
git diff --check
git status --short
```

補助回帰として、他の manifest（`crates/application`、`crates/web-server`、`src-tauri`、`crates/macos-bridge`）と `node --test` は [PHASE-WINDOWS-VERIFICATION.md](PHASE-WINDOWS-VERIFICATION.md#3-build--tests--fmt--clippy) のコマンドを使う。今回の Todoist 変更は core だけなので、必須とするかはレビューで決める。

### 注意

- ignored の件数は OS で異なる（macOS 専用・Windows 専用の `#[ignore]` テストがあるため）。macOS の4件と一致しなくても失敗とはしない。`--ignored` は実環境に接続するテストを含むため実行しない。
- 前回の Windows 検証では、サンドボックス内で一時 DB の初期化とループバック fixture が失敗した。同様の失敗は原因を記録してから通常権限で再実行し、失敗した実行を成功に数えない。
- Windows で `Busy` が再現しなくても macOS の問題は未解決として扱う。
