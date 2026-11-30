# 開発引き継ぎ

一時的な進捗と次の工程を記録する。永続的なルールは [AGENTS.md](../AGENTS.md) を参照する。工程が進んだらこの文書を更新する。

## 現在の状態（2026-11-30）

- ブランチ `feature/notion-sync`。製品コードの基準は `d706e8680f8aea812edb3af8f58b201d361b9434`（`feat(todoist): guard backup restoration and safely cancel restores`）。その上に文書コミット `f4d62e9`（`docs: establish agent guidelines and development handoff`）がある。
- Phase 3E-5B-3C-3 まで完了。開発環境を macOS（Codex）から Windows 11（Claude Code）へ移行し、Phase 3E-5W の Windows ベースライン検証を実施した（レビュー待ち）。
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
| Windows | 5B-2R | 通常版820件成功・1件 ignored、全機能版875件成功・1件 ignored |
| Windows 11（x86_64 MSVC、Rust 1.97.1） | 3E-5W（2026-11-30） | 通常版858件成功・1件 ignored、全機能版918件成功・1件 ignored、失敗0件。重点反復は両構成5回とも成功、`Busy` なし。両構成の Clippy・fmt・`git diff --check` 成功。詳細は下記 |

詳細は [TODOIST-STATE-RECOVERY.md の Phase 3E-5C 引き継ぎ](TODOIST-STATE-RECOVERY.md#phase-3e-5c-への-macos-並列テスト引き継ぎ) を参照する。

## 未解決の問題

- **macOS 並列テストの `State(Busy)`**。`Scenario::writer` から呼ぶ `open_writer` で低頻度に失敗する。単独実行では再現しない。`acquire_lock` の `try_lock` 競合（`WouldBlock`）と SQLite の `DatabaseBusy`／`DatabaseLocked` がどちらも `StateError::Busy` に集約されるため（`src/todoist_sync/state.rs`）、発生元は未判別。子プロセス生成時の Writer lock FD 継承は仮説で、観測されていない。ロック条件・再試行・`busy_timeout` は変更していない。失敗テスト名と実行条件は上記の引き継ぎ節にある。

## OS ごとの未検証事項

| OS | 未検証 |
| --- | --- |
| Windows | 既定並列の全件回帰の反復（3E-5W では各構成1回のみ）。`MoveFileExW` の書き抜きが電源断後に保たれるか、他プロセスが開いている稼働 DB の置換時の挙動（ウイルス対策・インデクサーによる共有違反を含む）。CLI バイナリ（`tests/cli.rs`）経由の Todoist 操作は重点反復の対象外 |
| macOS | `Busy` の原因と修正 |
| Linux | 全件回帰、復元・取り消し、強制終了、排他 |
| 全 OS | 物理的な電源断とストレージ媒体の永続性 |

## 次の工程

1. Phase 3E-5W：Windows 移行後のベースライン検証（実施済み、レビュー待ち）
2. **Phase 3E-5C-1A**：macOS `State(Busy)` の原因調査（`try_lock` と SQLite の区別、子プロセスの開始・終了時刻との照合）
3. Phase 3E-5C-1B：原因に応じた修正

5C-1A・5C-1B は macOS 上の Claude Code で実施する。Windows の結果だけで完了としない。
4. Phase 3E-5C-2：別プロセス間の CLI 排他
5. Phase 3E-5C-3：外部変更・計画失効・競合保護
6. Phase 3E-5D：実環境での所有権保護
7. Phase 3E-5E：性能測定・API 要求数の改善
8. Phase 3E-5F：最終レビュー
9. Phase 3E-6：本番接続
10. Phase 4：取得要求の制御／Phase 5：Linux・VPN 対応／Phase 6：Notion ボタン連携／Phase 7：自宅サーバー運用

## Phase 3E-5W：Windows ベースライン検証（2026-11-30、レビュー待ち）

製品コードは `d706e86` のまま、文書コミット `f4d62e9` の上で実施した。対象は core の Rust 回帰だけで、Node・Python・別 manifest の crate は対象外とした。`fcntl` を使う `tests/test_recurring_runner.py` は Windows では実行しない。`--ignored` は実行していない。

### 実行環境

| 項目 | 値 |
| --- | --- |
| OS | Windows 11 Home 10.0.26200、`x86_64-pc-windows-msvc` |
| Rust | stable-x86_64-pc-windows-msvc、rustc・cargo 1.97.1、clippy 0.1.97、rustfmt 1.9.0（MSRV は `Cargo.toml` の 1.89） |
| MSVC | ビルドとリンクが成功したため利用可能（版は未記録） |
| 依存 | 既存の crates キャッシュで `--offline` 解決。crates.io への接続なし |

通常版と全機能版で `CARGO_TARGET_DIR` を分けた（`target/w5-default`、`target/w5-all`）。共通の出力パスの CLI バイナリ（`CARGO_BIN_EXE_assignment-manager`）を別構成で上書きしないためである。Todoist の子プロセス試験は各テストバイナリ自身（`current_exe`）を起動する。

### 静的チェックと全件回帰

```powershell
cargo fmt --all --check
$env:CARGO_TARGET_DIR = 'target/w5-default'
cargo clippy --locked --offline --all-targets -- -D warnings
cargo test --locked --offline
$env:CARGO_TARGET_DIR = 'target/w5-all'
cargo clippy --locked --offline --all-targets --all-features -- -D warnings
cargo test --locked --offline --all-features
git diff --check
```

| 対象 | 通常版 | 全機能版 |
| --- | --- | --- |
| lib（`src/lib.rs`） | 795成功・1件 ignored | 829成功・1件 ignored |
| bin（`src/main.rs`、`cli::` を含む） | 39成功 | 59成功 |
| `tests/cli.rs` | 12成功 | 18成功 |
| doctest | 12成功 | 12成功 |
| 合計 | **858成功・1件 ignored・失敗0** | **918成功・1件 ignored・失敗0** |
| 所要時間 | 約1分45秒（ビルド込み） | 約1分50秒（ビルド込み） |

ignored は両構成とも `windows_moodle_tls::tests::windows_saved_moodle_crl_offline`（Windows 専用）。fmt・両構成の Clippy・`git diff --check` は成功（exit 0）。

macOS 5B-3C-3（単独実行で通常版866成功＋4件 ignored、全機能版920成功＋4件 ignored）との差は、通常版で11件、全機能版で5件少ない。主な理由は OS 別の `cfg`：macOS 専用の `webclass_browser::macos`（3件）、`notion::http_tests::verification_live`（2件、macOS では ignored）、Keychain の往復試験（1件、macOS では ignored）、`cli::todoist::tests::restore` の `cfg(unix)` 試験（1件）など。Windows 専用は `windows_moodle_tls_tests`（2件）と `cli::moodle_review::windows`（1件）など。構成ごとに差が異なる理由も含め、1件単位の照合は macOS の `--list` 出力がないため未実施。

### 重点反復

対象: プロセス強制終了と再起動、Writer lock と別プロセス排他、SQLite COMMIT 失敗、hot rollback journal と CLI 復旧、復旧候補選択・上限、隔離、意図調査、NeedsReview 読み戻し、復元中の書き込み停止、cancel-restore、復元途中の強制終了。

絞り込み条件（libtest の部分一致、lib と bin の両テストバイナリに適用）:

| フィルタ | 件数 | 内容 |
| --- | ---: | --- |
| `todoist_sync::apply::tests::integrated_tests::crash_tests::` | 41 | 強制終了・再起動（9）、`sqlite_faults`（COMMIT 失敗・hot journal、8）、`recovery_review`（候補選択・上限・NeedsReview 読み戻し、10）、`isolation_tests`（6）、`restore_tests`（復元停止・取り消し・復元中の強制終了、8） |
| `todoist_sync::apply::tests::integrated_tests::integrated_apply_fails_before_network_when_a_distinct_process_holds_the_writer` | 1 | 別プロセス Writer 排他 |
| `todoist_sync::apply::tests::integrated_tests::integrated_lock_child` | 1 | 上記の子プロセス入口 |
| `todoist_sync::state::tests::process_lock_excludes_writers_but_allows_preview_and_releases_after_exit` | 1 | Writer lock・プロセス終了での解放 |
| `todoist_sync::state::tests::hold_writer_in_child` | 1 | 上記の子プロセス入口 |
| `todoist_sync::state::tests::completion::both_directions_survive_reopen_with_distinct_recovery_rules` | 1 | 意図調査（`inspect_intent`）と子プロセス |
| `cli::todoist::tests::` | 22／33 | CLI（6）、`journal`（hot journal と CLI 復旧・意図調査、4）、`restore`（Windows 12件、`cfg(unix)` 1件を除く）、全機能版のみ `loopback`（11） |
| 合計 | **68（通常版）／79（全機能版）** | lib 46件、bin 22件／33件 |

`crash_tests` は `src/todoist_sync/integrated/execution/crash_tests.rs` にあるが、`#[path]` で `todoist_sync::apply::tests::integrated_tests` の下に組み込まれている。

```powershell
$filters = @(
  'todoist_sync::apply::tests::integrated_tests::crash_tests::',
  'todoist_sync::apply::tests::integrated_tests::integrated_apply_fails_before_network_when_a_distinct_process_holds_the_writer',
  'todoist_sync::apply::tests::integrated_tests::integrated_lock_child',
  'todoist_sync::state::tests::process_lock_excludes_writers_but_allows_preview_and_releases_after_exit',
  'todoist_sync::state::tests::hold_writer_in_child',
  'todoist_sync::state::tests::completion::both_directions_survive_reopen_with_distinct_recovery_rules',
  'cli::todoist::tests::'
)
$env:CARGO_TARGET_DIR = 'target/w5-default'
1..5 | ForEach-Object { cargo test --locked --offline --lib --bins -- --test-threads=4 @filters }
$env:CARGO_TARGET_DIR = 'target/w5-all'
1..5 | ForEach-Object { cargo test --locked --offline --all-features --lib --bins -- --test-threads=4 @filters }
```

実際の実行は同じ引数を Git Bash から渡した。対象件数は `-- --list` で確認した。

| 構成 | 1回目 | 2回目 | 3回目 | 4回目 | 5回目 |
| --- | --- | --- | --- | --- | --- |
| 通常版（68件） | 成功 | 成功 | 成功 | 成功 | 成功 |
| 全機能版（79件） | 成功 | 成功 | 成功 | 成功 | 成功 |

各回 lib 46件は約30.0秒、bin は通常版約0.5秒、全機能版約5.5秒。`Busy`・失敗・panic の出力はなく、終了後にテストプロセスは残っていない。サンドボックスによる失敗も発生していない。

### 発見事項

- Windows 固有の実装問題、テスト基盤の問題、OS ファイルロック競合、SQLite の Busy／Locked はいずれも観測されなかった。
- lib の重点反復は毎回ほぼ30.0秒で、ばらつきが小さい。待機時間で律速されているテストがある可能性がある（未調査、不具合とは判断していない）。
- Windows で再現しないことは macOS の `Busy` が解決した根拠にならない。Phase 3E-5C-1A は macOS で調査する。
