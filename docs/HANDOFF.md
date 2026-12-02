# 開発引き継ぎ

一時的な進捗と次の工程を記録する。永続的なルールは [AGENTS.md](../AGENTS.md) を参照する。工程が進んだらこの文書を更新する。

## 現在の状態（2026-11-30）

- ブランチ `feature/notion-sync`。製品コードの基準は `d706e8680f8aea812edb3af8f58b201d361b9434`（`feat(todoist): guard backup restoration and safely cancel restores`）。その上に文書コミット `f4d62e9`（`docs: establish agent guidelines and development handoff`）がある。
- Phase 3E-5B-3C-3 まで完了。開発環境を macOS（Codex）から Windows 11（Claude Code）へ移行し、Phase 3E-5W の Windows ベースライン検証を実施した（承認済み）。macOS（Apple M2、Claude Code）で Phase 3E-5C-1A の `Busy` 原因調査を行い、承認された。Phase 3E-5C-1B（lib と bin のテスト基盤の修正）は承認され、`3454b33` でコミットした。Phase 3E-5C-2（別プロセス間の CLI 排他の検証）は承認され、`c9ca4c2` でコミットした。Phase 3E-5C-3（外部変更・計画失効・競合保護の監査と試験の追加）は承認され、コミットした。**Phase 3E-5C は終了**。Windows へ移行して `8f699c2` で Phase 3E-5C-W（5C 全体の回帰検証）を実施し、失敗 0 だった（承認済み）。**Phase 3E-5C-W は完了**。コミットは `76a7e9b`。Phase 3E-5D（実環境の所有権保護）は 2026-11-30 に Windows で D0〜D6 と D8 を実施し、D7（不可逆操作）は実施していない。管理ラベル所有権の合成テストを追加した。授業ラベルの現行挙動は正式な仕様として採用した。5D は最終差分レビューを終えてコミットした。Phase 3E-5E は 5E-0（現状調査と計画、承認済み）の後、5E-1（[ベンチマーク基盤](#phase-3e-5e-1ベンチマーク基盤2026-11-30承認済み)）も承認され、[最終レビューと仕様確定](#phase-3e-5e-1-最終レビュー仕様確定コミット2026-11-30)を経てコミットした。5E-2（[規模別性能測定](#phase-3e-5e-2-規模別性能測定2026-11-30承認済みコミット済み)）は r2 を正式な基準値として承認され、最終レビューを経てコミットした。5E-3（[障害・運用負荷測定](#phase-3e-5e-3-障害運用負荷測定2026-12-01)）を実施してコミットした。5E-2・5E-3 の完了は承認された。5E-4（[最適化設計](#phase-3e-5e-4-最適化設計2026-12-01)）は提案の後、利用者の方針に沿って 5E-4R（[設計の確定](#phase-3e-5e-4r-最適化設計の確定2026-12-01承認済み)）で改訂し、最終設計レビューの指摘を反映した第 2 版が承認された。5E-5 は 5E-5A〜5E-5E に分割し、工程ごとにレビューを受ける。5E-5A（[休止と全件確認](#phase-3e-5e-5a-休止と全件確認2026-12-01承認済み)）は承認され、最終レビューを経てコミットした。5E-5B（[流量制限と遮断](#phase-3e-5e-5b-流量制限と遮断2026-12-01承認済み)）は承認され、最終レビューを経てコミットした。5E-5C（[ローカル段階・安全上限・処理予算](#phase-3e-5e-5c-ローカル段階安全上限処理予算2026-12-02承認済み)）は承認され、最終レビューを経てコミットした。5E-5D（[観測の矛盾の原因の表示](#phase-3e-5e-5d-観測の矛盾の原因の表示2026-12-02実装済みレビュー待ち)）は承認され、`b294349`・`89f7515` でコミットした。5E-5E-1・5E-5E-2（[最終安全性検証・Windows 性能再測定](#phase-3e-5e-5e-1-5e-5e-2-最終安全性検証windows-性能再測定2026-12-02)）は実施済みで、Windows の性能測定は承認された（最終レビューの指摘を反映）。5E-5E-3（[macOS 検証](#phase-3e-5e-5e-3-macos-クロスプラットフォーム検証2026-12-02実施済みレビュー待ち)）を実施した（レビュー待ち）。Ubuntu の検証と 5E-6 は未着手。
- 現行の版（5E-5C の作業ツリー）: 計画ハッシュ `todoist-integrated-v7`、通常承認 `integrated-sync-v5`、復旧承認 `integrated-sync-v2`、Todoist StateStore schema v2。コードの定数（`src/todoist_sync/integrated.rs`、`src/todoist_sync/integrated/execution/preview.rs`、`src/todoist_sync/state.rs`）と一致することを確認済み。LMS 用 DB の schema v3（`src/persistence.rs`）は別物。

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
| macOS 26（Apple M2、Rust 1.97.1） | 3E-5C-3（2026-11-30） | 既定並列の全回帰で通常版874成功・4件 ignored、全機能版932成功・4件 ignored、失敗0。新規の外部変更・承認の試験は各20回成功。両構成の Clippy・fmt・`git diff --check` 成功。詳細は下記 |
| macOS 26（Apple M2、Rust 1.97.1） | 3E-5C-2（2026-11-30） | 既定並列の全回帰で通常版869成功・4件 ignored、全機能版927成功・4件 ignored、失敗0（`tests/cli.rs`・doctest まで実行）。新規の競合試験は単独30回と、bin・`tests/cli.rs` 全体での10回反復がすべて成功。両構成の Clippy・fmt・`git diff --check` 成功。詳細は下記 |
| macOS 26（Apple M2、Rust 1.97.1） | 3E-5C-1B（2026-11-30） | 既定並列の全回帰3回で、通常版は867成功・4件 ignored、全機能版は921成功・4件 ignored。両構成とも毎回 lib・bin・`tests/cli.rs`・doctest まで実行され、失敗0。bin の既定並列40回は両構成とも全回成功。予期しない `Busy` 0件。両構成の Clippy・fmt・`git diff --check` 成功。詳細は下記 |
| Windows 11（x86_64 MSVC、Rust 1.97.1） | 3E-5D（2026-11-30、試験は `4f5249d`） | 既定並列の全回帰で通常版872成功・1件 ignored、全機能版936成功・1件 ignored、失敗0。両構成の Clippy・fmt・`git diff --check` 成功。詳細は下記 |
| Windows 11（x86_64 MSVC、Rust 1.97.1） | 3E-5C-W（2026-11-30、`8f699c2`） | 既定並列の全回帰で通常版867成功・1件 ignored、全機能版931成功・1件 ignored、失敗0。重点試験は4スレッドで両構成5回ずつ成功。予期しない `Busy` 0件。両構成の Clippy・fmt・`git diff --check` 成功。詳細は下記 |
| Windows 11（x86_64 MSVC、Rust 1.97.1） | 3E-5W（2026-11-30） | 通常版858件成功・1件 ignored、全機能版918件成功・1件 ignored、失敗0件。重点反復は両構成5回とも成功、`Busy` なし。両構成の Clippy・fmt・`git diff --check` 成功。詳細は下記 |

詳細は [TODOIST-STATE-RECOVERY.md の Phase 3E-5C 引き継ぎ](TODOIST-STATE-RECOVERY.md#phase-3e-5c-への-macos-並列テスト引き継ぎ) を参照する。

## 未解決の問題

- **macOS 並列テストの `State(Busy)`**。原因（5C-1A で特定）は、子プロセス生成から `exec` までの FD 継承による `flock` の `WouldBlock`。5C-1B で lib（プロセス内 `RwLock` ゲート）と bin（テスト範囲の排他）のテスト基盤を修正し、両方で再発しなくなった（`3454b33`）。`tests/cli.rs` は同じ機構が理論上あり得るが、再現していないので変更していない。詳細は下記「Phase 3E-5C-1B」。

## OS ごとの未検証事項

| OS | 未検証 |
| --- | --- |
| Windows | 既定並列の全件回帰の反復（3E-5W・5C-W とも各構成1回のみ）。spawn gate を外した再現（`AM_BUSY_REPRO_UNPROTECTED`）。実バイナリでの apply・recover の Writer 競合（全 OS 共通の制約）。`MoveFileExW` の書き抜きが電源断後に保たれるか、他プロセスが開いている稼働 DB の置換時の挙動（ウイルス対策・インデクサーによる共有違反を含む） |
| macOS | `tests/cli.rs` の同じ機構による `Busy`（理論上あり得るが、単独実行15回と全回帰9回で再現なし、未対策） |
| Linux | 全件回帰、復元・取り消し、強制終了、排他、5C 関連の変更 |
| 全 OS | 物理的な電源断とストレージ媒体の永続性 |
| 全 OS（実環境） | 紐付け済みタスクの完全削除、データソース間の移動、所有ラベルの取り消しの適用と付け直し（合成テストのみ） |

## 次の工程

1. Phase 3E-5W：Windows 移行後のベースライン検証（承認済み）
2. Phase 3E-5C-1A：macOS `State(Busy)` の原因調査（承認済み）
3. Phase 3E-5C-1B：テスト基盤の修正（承認済み、`3454b33`）

5C-1A〜5C-3 は macOS 上の Claude Code で実施した。5C-W は Windows で行い、macOS の結果だけで Windows を検証済みとしない。
4. Phase 3E-5C-2：別プロセス間の CLI 排他（承認済み、`c9ca4c2`）
5. Phase 3E-5C-3：外部変更・計画失効・競合保護（承認済み、コミット済み）。**Phase 3E-5C 終了**
5a. **Phase 3E-5C-W**：Windows で 5C 全体の回帰検証。通常版・全機能版の全回帰、5C-1B のテスト基盤（lib のゲート、bin の範囲排他）、5C-2 の別プロセス競合試験（`contention`、`tests/cli.rs` の実バイナリ試験）、5C-3 の外部変更・承認試験。macOS の結果だけで完了としない（承認済み、完了）
6. Phase 3E-5D：実環境での所有権保護（実施・レビュー済み。D7 は未実施。[記録](TODOIST-OWNERSHIP-VERIFICATION.md)）
7. Phase 3E-5E：性能測定・API 要求数の改善（[5D からの評価項目](#5e5f-の評価項目5d-から)を含む）
8. Phase 3E-5F：最終レビュー（同上）
9. Phase 3E-6：本番接続
10. Phase 4：取得要求の制御／Phase 5：Linux・VPN 対応／Phase 6：Notion ボタン連携／Phase 7：自宅サーバー運用

## Phase 3E-5W：Windows ベースライン検証（2026-11-30、承認済み）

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

## Phase 3E-5C-1A：macOS `State(Busy)` の原因調査（2026-11-30、承認済み）

macOS 26（Darwin 25.6.0）、Apple M2（8論理 CPU）、Rust 1.97.1。HEAD `9f2d88d`。製品コードの挙動は変更していない。追加したのはテストビルド（`cfg(test)`）限定の診断と、環境変数で有効化する再現試験だけで、いずれも未コミット。実 API・資格情報・`local/` には触れていない。

### 結論

- **発生源**：`src/todoist_sync/state.rs` の `acquire_lock` 内 `File::try_lock`（`flock(LOCK_EX|LOCK_NB)`）が返す `WouldBlock`。SQLite の `DatabaseBusy`／`DatabaseLocked` ではない。
- **機構**：あるテストが Writer を drop して lock FD を閉じた直後に、同じテストプロセス内の別テストのスレッドが `Command::spawn` で子を生成していると、子は親の FD 表全体を複製する。`flock` は open file description に結び付くので、親が閉じても、子がその複製を持つ間はロックが残る。Rust は FD を `O_CLOEXEC` で開いている（観測でも `cloexec=true`）が、閉じられるのは子が `exec` するときで、生成から `exec` までの間は効かない。この間に直後の `open_writer` が `try_lock` すると `Busy` になる。`try_lock` は待機しないので、µs〜ms の窓でも失敗する。
- **再現条件**：同一プロセス内で Writer の解放から再取得までの間に、別スレッドが子プロセスを生成している場合。libtest の並列実行で、`crash_tests` などの子プロセス試験（1回の全件実行で約317回生成）と、Writer を頻繁に開閉する `Scenario` 系試験が同時に走ると起きる。

### 観測結果

以下は 5C-1A 時点の診断による記録である（5C-1B で、`Busy` の記録だけを残して整理した）。診断は `AM_BUSY_DIAG=<ファイル>` を設定したときだけ、1行1イベントで記録した。記録内容は単調時計（`CLOCK_UPTIME_RAW`、プロセス間で比較可能）、PID、システムのスレッド ID、テスト名（スレッド名）、FD 番号・`dev`・`ino`・`FD_CLOEXEC`、発生段階のバックトレース、SQLite の基本・拡張コード、子の生成開始・終了と子 PID、Writer の解放時刻。

| 段階 | 条件 | 結果 |
| --- | --- | --- |
| 1. 過去の失敗7件を単独反復 | `--test-threads=1`、5回 | 35/35成功、予期しない `Busy` 0（1回あたりロック取得230回、子生成32回） |
| 2. 同じ7件を並列反復 | 8スレッド、10回 | 70/70成功、予期しない `Busy` 0 |
| 3. 子プロセス試験との組み合わせ | `crash_tests::` 全体と Writer 排他・意図調査の子プロセス試験の計46件、既定並列、10回 | **2回失敗**（458成功・2失敗）。2件とも `Scenario::writer`（`src/todoist_sync/apply/tests.rs:341`）。下記 |
| 4. 制御された最小再現 | 下記 | 子生成ありで `Busy` が出て、生成なしでは0 |
| 5. 全件回帰（診断有効） | 通常版・全機能版を既定並列で各2回 | 全回成功、予期しない `Busy` 0 |

段階3の2件の詳細:

| 失敗テスト | 発生段階 | FD | 重なった子生成（別テスト） | 解放までの観測値 |
| --- | --- | --- | --- | --- |
| `recovery_review::needs_review_requires_the_receipt_binding_and_exact_managed_fields` | `seed_task` → `Scenario::writer` → `open_writer` → `lock_for_write` → `acquire_lock` | `cloexec=true` | `isolation_process_restart_prioritizes_new_intent_and_preserves_original` の `crash_child`。発生の2.9ms前に開始し、0.12ms後に終了 | 28µs |
| `crash_tests::marked_todoist_completion_killed_before_http_cannot_be_replayed` | 同上の経路 | `cloexec=true` | `prepared_create_requires_fresh_recovery_approval_and_observation_after_kill` の `crash_child`。発生の0.66ms前に開始し、2.7ms後に終了 | 6.8ms（上限値。下記） |

- 予期しない `Busy` は2件とも、発生時刻が別テストの子生成の区間内にあった。同じディレクトリの直前のロック取得は失敗テスト自身のもの（`initialize` または前の Writer）で、他のテストやプロセスはその lock ファイル（固有の `ino`）を開いていない。
- 「解放までの観測値」は別の FD で `try_lock` を繰り返して測った。プローブスレッドが再スケジュールされるまでの遅延を含むので、上限値として扱う。最小再現で、`spawn()` が戻った時点では子はすでに継承 FD を手放していることを確認した（posix_spawn、fork+exec の各300回で0件）。したがって保持期間は生成区間に収まる。
- 各実行で、期待どおりの `Busy`（排他を検証する試験、24〜28件）と、`sync_process_child` による SQLite COMMIT 失敗の注入（7件、`DatabaseBusy`・拡張コード5）は毎回同じ件数だった。`Scenario::writer` や `open_current` で SQLite が `Busy` を返した例は0件。

### 最小再現

- scratch の std だけの再現（リポジトリ外）：1スレッドがロックファイルを開いて `try_lock` して閉じる操作を繰り返し、別スレッドが子を生成する。

| 子の生成 | `flock`（`File::try_lock`） | POSIX `fcntl` ロック（SQLite と同種） |
| --- | --- | --- |
| なし | 0/5000 | — |
| `/usr/bin/true`（posix_spawn） | 5/5000 | — |
| 自身（posix_spawn） | 3/5000、13/20000 | 0/20000 |
| 自身（`pre_exec` で fork+exec を強制） | 2/5000、6/20000 | 0/20000 |

- リポジトリ内の再現試験 `todoist_sync::state::tests::busy_repro_writer_reopen_during_concurrent_spawn`（5C-1B で `writer_reopen_survives_concurrent_child_spawns` に改め、SQLite の対照は除いた。現在の手順は 5C-1B 節を参照）：製品の `StateStore::open_writer` を開閉する操作と、テストバイナリ自身の生成を並行させる。対照として、別 DB で `busy_timeout(0)` の `BEGIN IMMEDIATE` を並行実行する。`AM_BUSY_REPRO` が未設定なら何もせず成功する。

```bash
# 5C-1A 時点の手順（現在は使えない）
TMPDIR=<シンボリックリンクを含まない一時ディレクトリ> AM_BUSY_REPRO=20000 cargo test --locked --offline --lib busy_repro_writer_reopen_during_concurrent_spawn -- --nocapture
```

| 条件 | Writer `Busy` | 子生成 | SQLite `Busy`（`busy_timeout(0)`） |
| --- | --- | --- | --- |
| 子生成あり（3回） | 3、3、0（計6/60000）。6件とも親側の生成区間内 | 約5400回/回（中央値約0.2ms） | 0（計約86000回） |
| 子生成なし（`AM_BUSY_REPRO_NO_SPAWN=1`、3回） | 0/60000 | 0 | 0 |

### 区別と否定できた仮説

| 仮説 | 判定 | 根拠 |
| --- | --- | --- |
| fork から exec までの一時的な FD 継承 | **原因と確認** | 予期しない `Busy` は全件 `flock` 由来で、別テストの子生成の区間内に発生した。子生成なしでは0件。posix_spawn と fork+exec の両方で再現した |
| `FD_CLOEXEC` とロックの寿命 | 機構の一部 | `cloexec=true` を確認した。`spawn()` 復帰後に保持は残らない（0/600）。`exec` 後まで残る長期の継承は否定 |
| SQLite 接続・トランザクションの残存 | 否定 | `Scenario::writer` 経路で SQLite の `Busy` は0件。SQLite は POSIX ロックを使い、fork で継承されない（対照0件）。`busy_timeout` が2秒あるので、µs〜ms の競合は吸収される |
| テスト間の一時ファイル・環境変数の干渉 | 否定 | 各 `Scenario` は固有の tempdir と lock の `ino` を持つ。製品コードとこれらのテストに `set_var` はなく、子用の変数は `Command::env` で渡している |
| 製品コードのロック解放順序 | 否定 | `StateWriter` は `store`（接続）、`_lock` の順にフィールドを drop する。解放ログも接続を閉じた後に出る。単独実行では0件 |
| 子の未回収（kill 後の wait 漏れ） | 否定（静的） | 全生成箇所で `kill` の後に `wait` しており、Drop でも回収している |

### 実運用への影響（評価）

- **テスト環境固有**：失敗には「同一プロセス内で、別スレッドの子生成と、Writer の解放・再取得が同時に起きる」ことが必要。現在の `sync todoist` CLI は Todoist 経路で子プロセスを生成しない（製品の生成箇所は WebClass のブラウザ用 node と、テスト用の Keychain `security` だけ）。処理も逐次で、解放後に再取得する並行スレッドもない。別プロセス間では、保持側のプロセス終了で OS が解放するので、この経路はない。
- **OS**：macOS で確認した。Linux も `flock` は open file description 単位で、posix_spawn（`clone(CLONE_VM|CLONE_VFORK)`、FD 表は複製）でも同じ窓があると推定される（未検証）。Windows は Rust のファイルハンドルが非継承で、3E-5W でも発生していないことと整合する（推定）。
- **データ整合性**：影響なし。起きるのは偽の排他（フェイルセーフ側の `Busy`／`target_busy`）だけで、DB に触れる前に止まる。排他が破れる方向には働かない。
- **自宅サーバーの定期同期**：現行の1回1プロセスの起動形態では影響しない。将来、常駐プロセスが別スレッドで子を生成しながら Writer を開閉する設計にすると、まれに終了コード4（`target_busy`）が出得る。その場合は再試行を足す前に、この節の機構を前提に設計する。
- 同種の `flock`（`src/notion/state.rs` の LMS 側ロック、`inspection_lock` の共有ロック）も同じ機構の影響を受け得る。今回の失敗には含まれていない。

### 推奨する最小限の修正案（未実装）

1. **推奨（テスト基盤だけ）**：テストビルドで、プロセス全体に一つの `RwLock` を置く。`acquire_lock`・`inspection_lock` の `try_lock` 区間では読み取り側を、テストの子生成（`spawn()` の呼び出し全体）では書き込み側を保持する。`spawn()` が戻った時点で継承 FD は解放済みなので、`try_lock` が生成中の窓と重ならなくなる。製品のロック条件・再試行・`busy_timeout` は変えない。lib のテストの生成5箇所は今回 `busy_diag::spawn` に集約済み。bin 側（`cli::todoist::tests::journal` など）は lib が `cfg(test)` なしでリンクされるので、同じ仕組みを適用するには既存のテスト用 feature などの経路が必要になる（要検討）。
2. 代替案：子プロセスを使う試験を別のテストバイナリ（`tests/` 配下など）に分ける。並列性は保てるが、移動量が大きい。
3. 採らない案：`WouldBlock` の再試行（本物の競合を隠す）、`busy_timeout` の変更（SQLite は原因ではない）、テストの単独実行化。

### 残存リスク・未検証

- Linux・Windows での同じ再現試験は未実施。
- bin 側テスト（`cli::todoist::tests`、`tests/cli.rs`）の子生成は診断していない（5C-1B で bin の単体テストについて確認し、対策した）。lib とは別プロセスなので lib のテストとは干渉しないが、bin 内の並列試験同士では同じ機構が起こり得る。
- `released_after` はスケジューリング遅延を含む上限値。
- 環境の注意：macOS の既定の `TMPDIR`（`/var/folders/...`）は `/var` がシンボリックリンクなので、`check_path` がすべての一時 StateStore を `InvalidPath` で拒否する（今回の初回実行で全件失敗した）。今回は scratch 配下の実ディレクトリ（`/private/tmp/...`）を `TMPDIR` に指定して実行した。以前の macOS の検証でも、`docs/PHASE-WEB-4B2.md` に `TMPDIR=/private/tmp` で実行した記録がある。手順は 5C-1B 節と README の Checks を参照。

### 追加した診断・試験（5C-1A 時点。5C-1B で整理済み）

| ファイル | 内容 |
| --- | --- |
| `src/todoist_sync/state/busy_diag.rs`（新規、`cfg(test)`） | `AM_BUSY_DIAG` で有効になるイベント記録、`WouldBlock` 後の解放時間プローブ、SQLite の `Busy` のコード記録、子生成の区間記録（`spawn`）、`WriterRelease` |
| `src/todoist_sync/state.rs`・`state/restore.rs` | `acquire_lock`・`inspection_lock`・`sql_error` に `cfg(test)` のフックを追加。`StateWriter` に `cfg(test)` のフィールド（最後に drop）を追加。戻り値は不変 |
| `crash_tests/fixture.rs`・`integrated/execution/tests.rs`・`state/tests.rs`・`state/tests/completion.rs` | 子生成を `busy_diag::spawn` 経由に変更。`completion.rs` は `output()` を、同じく stdout・stderr をパイプする `spawn` + `wait_with_output` に置き換えた |
| `src/todoist_sync/state/tests.rs` | `busy_repro_writer_reopen_during_concurrent_spawn`（`AM_BUSY_REPRO` で有効） |

検証：`cargo fmt --all --check`、両構成の Clippy（`--all-targets -- -D warnings`）、`git diff --check` は成功。全件回帰は、通常版867成功・4件 ignored、全機能版921成功・4件 ignored（各2回、失敗0。5B-3C-3 からの +1 は再現試験）。修正（5C-1B）で診断を残すか除くかはレビューで決める。

## Phase 3E-5C-1B：macOS 並列テストの `Busy` 修正（2026-11-30、承認済み、`3454b33`）

macOS 26（Darwin 25.6.0）、Apple M2（8論理 CPU）、Rust 1.97.1。HEAD `9f2d88d`。変更は未コミット。製品のロック方式・ロック条件・再試行・`busy_timeout` は変えていない。製品ビルド（`cfg(not(test))`）では、各ロック取得経路は従来と同じ `try_lock` を呼ぶ。

### 修正内容

`src/test_spawn_gate.rs`（新規、lib の `cfg(test)` だけ）に、プロセス全体で一つの `RwLock<()>` を置いた。

| 側 | 使用箇所 | guard の保持範囲 |
| --- | --- | --- |
| 読み取り（`lock_attempt`） | `todoist_sync::state::acquire_lock` の `try_lock`（Writer・`initialize`・`migrate`・復元の `begin_restore`・`cancel_restore`・停止記録の処理はすべてこの関数を通る）、`restore::inspection_lock` の `try_lock_shared`、`notion::state::TargetLock::acquire` の `try_lock` | 非ブロッキングのロック呼び出し1回だけ。ファイルを開く処理、ロックの保持期間、DB 操作は含まない |
| 書き込み（`spawn`） | lib のテストの子プロセス生成すべて（8箇所。Todoist の crash・lock holder・`hold_writer`・意図調査、`university_network`、Notion の `recovery_tests`・`snapshot`、再現試験） | `Command::spawn()` の呼び出しだけ。子の実行中、`wait`、`kill`、`wait_with_output` は guard の外 |

- **なぜ十分か**：`spawn()` は、子が新しいイメージを `exec` して CLOEXEC の FD を閉じてから戻る（5C-1A で posix_spawn・fork+exec の各300回、復帰後の保持0件を確認）。ロックの試行が生成中と重ならなければ、別のテストの子が持つ古い複製は見えない。
- **取得順序とデッドロック**：guard の内側では別のロック（ゲート、ファイルロック、SQLite）を取らない。読み取りは入れ子にしない。書き込みの内側の `spawn()` は、std の内部処理以外では何も待たない。`PoisonError` は中身を取り出して続行する（ゲートは保護対象のデータを持たない）。取得順序の逆転は起き得ない。
- **意図的な競合の維持**：別プロセスが持つロックや、同じプロセス内で別の open file description が持つロックは、ゲートの有無にかかわらず `WouldBlock` を返す。排他試験の意味は変わらない（下記の集計で確認）。
- `output()`・`status()` を使っていた3箇所は、既定の標準入出力が変わらないよう、`stdin(null)`・`stdout(piped)`・`stderr(piped)` を明示したうえで `spawn` + `wait_with_output` に置き換えた。
- 製品コードの子生成（WebClass の node。Profile lock を意図的に継承させる）は、通常のテストでは ignored の対話型試験からしか呼ばれないので、変更していない。

### 診断コードの整理

- 5C-1A の `src/todoist_sync/state/busy_diag.rs` は削除した。FD 識別、解放時間プローブ、子生成区間の記録、`WriterRelease` フィールドがなくなった。
- 残したのは `test_spawn_gate::record_busy` だけ。`AM_BUSY_DIAG=<ファイル>` を設定したときだけ、`Busy` 1件につき1行（PID、テスト名、発生源 `flock`／`flock_shared`／`flock_notion`／`sqlite`、発生段階のバックトレース5フレーム）を追記する。回帰で意図的な `Busy` と予期しない `Busy` を区別するためで、未設定なら何もしない。
- 原因調査の根拠と手順は、上の 5C-1A 節に残した。

### 再現試験

`todoist_sync::state::tests::writer_reopen_survives_concurrent_child_spawns`。1スレッドが `StateStore::open_writer` の開閉を繰り返し、別スレッドがテストバイナリ自身を生成し続ける。

- 通常の実行：ゲートありで300回。`Busy` 0件を検証する（決定的。保護が正しければ必ず0）。
- `AM_BUSY_REPRO=N`：開閉回数を変える。
- `AM_BUSY_REPRO_UNPROTECTED=1`：生成がゲートを通らない（修正前の再現）。確率的なので件数を表示するだけで、成功条件にはしない。

```bash
TMPDIR="$(realpath "$TMPDIR")" AM_BUSY_REPRO_UNPROTECTED=1 AM_BUSY_REPRO=20000 cargo test --locked --offline --lib writer_reopen_survives_concurrent_child_spawns -- --nocapture
```

```bash
TMPDIR="$(realpath "$TMPDIR")" AM_BUSY_REPRO=20000 cargo test --locked --offline --lib writer_reopen_survives_concurrent_child_spawns -- --nocapture
```

| 条件（各3回、20,000回開閉） | `Busy` | 子生成 |
| --- | --- | --- |
| 保護なし | 24、14、17（計55） | 約3,345回/回 |
| 保護あり | 0、0、0 | 約3,350回/回 |

### 回帰検証

すべて `TMPDIR="$(realpath "$TMPDIR")"`（`/private/var/folders/...`）で実行した。

| 試験 | 条件 | 結果 |
| --- | --- | --- |
| 5C-1A で失敗を再現した lib の組み合わせ（`crash_tests::` 全体（過去に `Busy` が出た7件を含む）、Writer 排他、意図調査の子プロセス、再現試験、計47件） | 4スレッド10回、既定並列10回 | 20回とも47件成功（5C-1A では既定並列10回中2回失敗） |
| 3E-5W の重点フィルタ＋再現試験（lib 47件＋bin `cli::todoist::tests::`） | 通常版・全機能版で4スレッド10回ずつ | 通常版 70件（47＋23）、全機能版 81件（47＋34）が全回成功 |
| 全回帰（lib だけ対策した時点） | 両構成3回ずつ | 全機能版は3回とも成功。通常版は bin の `cli::todoist::tests::restore` が3回中2回（計3件）`Busy`／`target_busy` で失敗し、cargo がそこで止まったため、その回は `tests/cli.rs` と doctest が未実行。これを受けて bin を対策した（下記） |
| bin の単体テスト（bin 対策後） | 既定並列40回ずつ | 通常版は40回とも39成功・1件 ignored、全機能版は40回とも54成功・1件 ignored、失敗0（対策前の通常版は40回中5〜7回失敗） |
| 全回帰（bin 対策後、最終） | 通常版3回 | 3回とも lib 796・bin 39・`tests/cli.rs` 20・doctest 6＋6、計867成功・4件 ignored、失敗0。`tests/cli.rs` と doctest まで毎回実行された |
| 全回帰（bin 対策後、最終） | 全機能版3回 | 3回とも lib 830・bin 54・`tests/cli.rs` 25・doctest 6＋6、計921成功・4件 ignored、失敗0。`tests/cli.rs` と doctest まで毎回実行された |
| 静的チェック | `cargo fmt --all --check`、両構成の Clippy（`--all-targets -- -D warnings`）、`git diff --check` | 成功 |

`Busy` の集計（`AM_BUSY_DIAG` の記録）:

- lib の重点（47件）では毎回31件で、内訳は次のとおり。すべて意図的な競合で、各回同数。予期しない `Busy`（テスト失敗）は0件。
  - `flock` 20件：`cancel_restore_preserves_the_boundary_across_six_process_terminations` 11、`process_lock_excludes_writers…` 2、`restore_stop_cannot_start_while_apply_or_recover_owns_the_writer` 2、`integrated_apply_fails_before_network…` 1、子プロセス内（`sync_process_child`）4。前回の報告では19件と誤記しており、20＋4＋7＝31件が正しい
  - `flock_shared`（子プロセス内）4件
  - SQLite COMMIT 失敗の注入（`sync_process_child`）7件
- lib の全回帰では通常版119件・全機能版121件で、lib のみ対策した時点の3回と bin 対策後の3回で、いずれも同数。重点の31件に加え、LMS 側 `TargetLock` の使用中を検証するテスト（`flock_notion`）と、Writer の競合を検証する Todoist の単体試験が数件ある。いずれもテストは成功しており、決定的に発生する。
- bin は lib の `cfg(test)` が効かないので `AM_BUSY_DIAG` の記録は出ない。意図的な `Busy` は、それを検証する試験の成功で確認した：`journal::cli_hot_journal_respects_writer_held_by_another_process`（別プロセスが Writer を保持）、`restore::restore_stop_serializes_with_an_approval_issuer`、`restore::restore_stop_survives_a_kill_between_revoking_the_two_approval_files`。いずれも全回成功。
- 予期しない `Busy`（テスト失敗）は、最終の全回帰と bin 40回反復で lib・bin・`tests/cli.rs` とも0件。lib だけ対策した時点の bin の3件は、下記の bin 対策で解消した。

### CLI テストの扱い

| ハーネス | このプロセスが持つロック | 子生成 | 判定 |
| --- | --- | --- | --- |
| bin の単体テスト（`src/main.rs`、`cli::` 以下） | CLI の各処理をプロセス内で呼ぶので、`TargetLock` と Todoist の Writer をこのプロセスが持つ | `journal.rs` の `pause_test_child`（journal・restore・loopback 試験の16箇所から使用） | **影響あり（確認済み）、対策した**。下記 |
| `tests/cli.rs` | ハーネス自身も `initialize`・`open_writer`・`TargetLock` を使う。CLI は別プロセス（`CARGO_BIN_EXE`）として実行し、ロックはその CLI プロセスが持つ | CLI 実行43箇所と、ロック保持用の子1箇所 | 同じ機構は理論上あり得る。単独実行15回と全回帰9回（両構成）で失敗0。レビューの決定で変更対象外 |

bin の確認方法：`pause_test_child` に一時的なテスト限定の記録（子生成の開始・終了時刻）と panic hook を入れ、既定並列で40回実行した（記録は除去済み）。失敗は5回で、すべて `Busy` または `target_busy`（期待値 `state_version_unsupported` との不一致を含む）。5件とも、panic の時刻が別テストの子生成区間内か、その直後（区間の終了が panic の0.1〜0.3ms 後）だった。lib と同じ機構で、lib の `cfg(test)` ゲートが bin のテストには効かないことが原因である。

#### bin 側の対策（テスト構成の変更）

レビューの決定（2026-11-30）：Cargo feature を追加する案は採らず、テスト構成を変更する案で対策する。前回この節に「bin 対策は見送り」と書いたのは誤りで、見送ったのは feature 案だけである。

`src/cli/test_lock_scope.rs`（新規、bin の `cfg(test)` だけ）に、bin のテストプロセスで一つの `RwLock<()>` を置いた。lib のゲートと違ってロック試行そのものは包めない（lib は `cfg(test)` なしでリンクされる）。そのため「OS ロックの FD がプロセス内に存在し得る期間」と「子生成」を排他する。

| 側 | 使用箇所 | 保持範囲 |
| --- | --- | --- |
| 共有（`os_lock_scope()`） | 同じプロセス内で OS ロックを扱う bin の試験30件。`cli::todoist::tests` 3件、`journal` 3件、`restore` 12件、`loopback` 11件（全機能版のみ）、`cli::tests::complete_cli_dry_run_uses_mock_and_leaves_state_unchanged` 1件（全機能版のみ） | 試験本体の先頭で取得し、最後に解放する（最初に宣言するので、試験が開いたロックより後に drop される） |
| 排他（`spawn()`） | `pause_test_child`（bin で唯一の子生成箇所） | `Command::spawn()` の呼び出しだけ。呼び出し元の試験が持つ共有側をいったん手放してから取得し、生成後に解放して共有側を取り直す。子の実行中、`wait`、`kill` は範囲外 |

- **排他の範囲**：子生成は、OS ロックを扱う他の試験が実行中でない間だけ行われる。生成中の子に複製されるのは、生成する試験自身の FD だけになる。それは `spawn()` が戻る前に子側で閉じられ、生成する試験は生成中に自分のロックを再取得しない。
- **並列性**：OS ロックを扱う試験同士は共有側なので並列のまま。対象外の試験は排他に参加しない。通常版は bin 40件中20件（対象18件、子プロセス側の入口2件を除く）、全機能版は55件中23件（対象30件、入口2件を除く）で、引数・設定・結果コードの解析、資格情報、WebClass などである。待ちが生じるのは、子生成の瞬間とそのときに実行中の対象試験の間だけ。bin 単体の所要時間は約0.4秒から約0.57秒（通常版）になった。
- **デッドロックと順序**：共有側は試験ごとに1回だけ取り、入れ子は `assert` で禁止した。生成する試験は、排他側を待つ前に自分の共有側を手放す。どちらの側を持っている間も別のロックは待たない。試験同士の待ち合わせもない（一時ディレクトリは試験ごとに別）。
- **意図的な排他試験**：別プロセスが Writer を保持する試験、承認発行との直列化、強制終了の試験は従来どおり成功する。対象外にしたのは子プロセス側の入口（`journal_spill_child`、`restore_stop_revocation_child`）だけ。
- 禁止事項（Cargo feature 追加、製品コードの挙動変更、再試行、全試験の直列化、ignored 化）には当たらない。`tests/cli.rs` は変更していない。

採らなかった案：lib に専用 feature を追加し、自身を dev-dependency で参照する案（レビューで不採用）。再試行、`busy_timeout` の変更、bin テストの単独実行化。

### TMPDIR（別問題）

- macOS の既定の `TMPDIR`（`/var/folders/...`）は `/var` がシンボリックリンクなので、`check_path` が一時 StateStore を `InvalidPath` で拒否する。今回の `Busy` とは無関係で、`check_path` とシンボリックリンク保護は変更していない。
- 検証手順：`TMPDIR="$(realpath "$TMPDIR")"` を付けて実行する（README の Checks に追記した）。以前の macOS 検証は `TMPDIR=/private/tmp` で行っている（`docs/PHASE-WEB-4B2.md`）。
- テスト基盤での最小対応案（未実装）：テスト用の一時ディレクトリ作成を共通の補助関数（`tempfile::tempdir_in(fs::canonicalize(env::temp_dir()))`）に寄せる。ただし `tempfile::tempdir()` は18ファイル・83箇所あり、変更範囲が広いので、手順の文書化にとどめた。

### Windows・Linux

- Windows：lib のゲートと bin の排他は、どちらも OS に依存しない `cfg(test)` のコードで、Windows 固有の変更はない。Windows のハンドルは継承されないので、ゲートはあっても動作に影響しない想定だが、Windows では未実行。
- Linux：`flock` と posix_spawn（`clone(CLONE_VM|CLONE_VFORK)`）で同じ窓があり、ゲートも同じく効くと推定される。実行は未検証。

### 変更ファイル（5C-1A の文書変更を含む、未コミット）

| ファイル | 内容 |
| --- | --- |
| `src/test_spawn_gate.rs`（新規）、`src/lib.rs` | ゲートと `record_busy`（`cfg(test)`） |
| `src/todoist_sync/state.rs`・`state/restore.rs`・`src/notion/state.rs` | ロック試行をゲート経由にし、`Busy` を記録する（`cfg(test)` だけ）。製品ビルドの処理は従来どおり |
| `crash_tests/fixture.rs`・`integrated/execution/tests.rs`・`state/tests.rs`・`state/tests/completion.rs`・`src/university_network_tests.rs`・`notion/http_tests/snapshot.rs`・`notion/http_tests/trial_tests/recovery_tests.rs` | 子生成をゲート経由に変更。`state/tests.rs` に再現試験を追加 |
| `src/cli/test_lock_scope.rs`（新規）、`src/cli/mod.rs` | bin のテスト範囲の排他（`cfg(test)`） |
| `src/cli/todoist/tests.rs`・`tests/journal.rs`・`tests/restore.rs`・`tests/loopback.rs`・`src/cli/tests.rs` | 対象試験30件の先頭に `os_lock_scope()` を追加。`pause_test_child` を `test_lock_scope::spawn` 経由に変更 |
| `README.md` | Checks に macOS の `TMPDIR` 正規化手順を追記 |
| `AGENTS.md` | 使用言語のルール（5C-1A 後に追加） |
| `docs/HANDOFF.md` | 5C-1A・5C-1B の記録 |

## Phase 3E-5C-2：別プロセス間の CLI 排他（2026-11-30、承認済み、`c9ca4c2`）

macOS 26、Apple M2、Rust 1.97.1。5C-1B を `3454b33` でコミットした後に実施した。変更は試験の追加だけで、製品コード・ロック条件・再試行・`busy_timeout`・Cargo feature は変えていない。未コミット。

### 既存の排他試験で確認済みだった範囲

| 対象 | 既存の試験 | 方式 | 確認内容 |
| --- | --- | --- | --- |
| Writer lock の基本 | `todoist_sync::state::tests::process_lock_excludes_writers_but_allows_preview_and_releases_after_exit` | ライブラリ API、別プロセスがロックを保持 | `open_writer`・`initialize` は Busy、読み取りは可、保持プロセスの終了後に再取得できる |
| apply と別プロセスの保持 | `integrated_apply_fails_before_network_when_a_distinct_process_holds_the_writer` | ライブラリ API、別プロセス | API 接続前に拒否 |
| 実行中の apply・recover と復元 | `crash_tests::restore_tests::restore_stop_cannot_start_while_apply_or_recover_owns_the_writer` | ライブラリ API、子の apply・recover を `MayHaveSent` で停止 | `begin_restore` は Busy、HTTP 0件 |
| 強制終了・hot journal・復旧 | `crash_tests::`（強制終了9件、`sqlite_faults` 8件、`recovery_review` 10件ほか） | ライブラリ API、子プロセスの強制終了 | 未解決意図、UUID、ペイロード、紐付け、基準の保全と、同じ UUID での復旧 |
| hot journal と別プロセスの保持 | `cli::todoist::tests::journal::cli_hot_journal_respects_writer_held_by_another_process` | CLI 関数、別プロセスがロックファイルだけを保持 | apply・recover・disable は終了コード4の `target_busy`、DB・journal は不変 |
| 承認発行と復元 | `restore::restore_stop_serializes_with_an_approval_issuer` | CLI 関数、同じプロセス内の別スレッド | `begin-restore` は `target_busy` |
| 承認ロックと apply | `loopback::cli_approval_lock_and_apply_lock_exclude_each_other_and_changed_batch_stops` | CLI 関数、同じプロセス内の別ハンドル | apply は終了コード4、送信0件、解放後に再実行できる |
| 復元停止 | `tests/cli.rs` の `todoist_restore_stop_is_enforced_by_new_cli_processes` | 実バイナリ | 停止中は書き込み系を拒否 |
| LMS 側のロック | `tests/cli.rs` の `a_second_process_is_rejected_and_a_killed_process_releases_the_lock` | 実バイナリ | 別プロセスの保持中は `target_busy`、強制終了で解放 |

不足していたのは、**実際の CLI の apply・recover を実行中の別プロセス**に対する競合と、実バイナリでの Todoist の Writer 競合だった。

### 追加した試験

**A. CLI 関数を別プロセスで実行する試験**（`src/cli/todoist/tests/loopback/contention.rs`、bin の単体テスト、全機能版（`synthetic-https-fixture`）のみ）

- 子プロセス（テストバイナリの `contender_child`）が CLI の `run(Action::Apply|Recover)` を、loopback の `Bridge` に向けて実行する。間に試験内の中継（`Relay`）を置き、Todoist の書き込み要求（`POST /api/v1/sync` の `commands`）だけを保留する。子は書き込みの直前で Writer を保持したまま止まる。この時点で意図は `MayHaveSent` まで永続化されている。
- 親プロセスから CLI 関数で各操作を競合させる。中継が書き込みを保留している間は `Bridge` に届いた書き込みがないので、`Bridge` のコマンド記録で各プロセスの書き込み件数を数えられる。
- 子の生成は 5C-1B の `test_lock_scope::spawn` を使い、親試験は `os_lock_scope` を保持する。

| 試験 | 先行プロセス | 競合と結果 |
| --- | --- | --- |
| `a_second_cli_process_cannot_write_while_apply_owns_the_writer` | apply（`item_add` を保留） | 下記の共通確認の後に保留を解放。先行は終了コード0（confirmed 1、書き込み1件）。旧ハッシュの apply は終了コード2 の `plan_hash_mismatch`。新しいプレビューのハッシュは異なり、作成0件。新ハッシュの apply は終了コード0 でロックを再取得でき、書き込みは計1件のまま |
| `recover_processes_exclude_each_other_and_a_killed_owner_keeps_its_intent` | recover（受領を失った作成の再送を保留） | 1つ目の先行を保留中に SIGKILL し、保留した要求は破棄した（書き込み0件）。OS がロックを解放し、別プロセスから `open_writer` できる。プレビューは引き続き recovery フェーズで、再送1件。2つ目の先行も保留中に共通確認を行ってから解放し、終了コード0（recovered 1）。再送は最初の送信と UUID・ペイロードまで同一（`commands` が同じ値で2件）。強制終了前後のどちらの旧ハッシュの recover も終了コード2。その後のプレビューは `local_state` で、apply は終了コード0 |
| `a_second_state_directory_for_the_same_target_is_not_excluded` | apply（保留） | 否定例。下記「排他保証の限界」 |

共通確認（`compete_while_held`。先行が Writer を保持中、親プロセスから実行）:

| 競合操作 | 結果 |
| --- | --- |
| apply（`--apply` 相当） | 終了コード4、`status=busy`、`error=target_busy`、`executed=0` |
| recover | 同上 |
| enable-writes（`metadata`、`recover-metadata`） | 終了コード4、`busy`／`target_busy`。資格情報・確認プロンプトには到達しない |
| disable-writes（全体、`--scope metadata`） | 終了コード4、`busy`／`target_busy` |
| 別ハンドルでの `open_writer` | `Busy`（Writer は同時に1プロセスだけ） |
| status | 終了コード0（許可）。先行の未解決意図が `pending=1` として見える |
| dry-run | 終了コード0（許可。既存仕様どおり、Writer を取らない読み取りトランザクション） |
| 競合前後の比較 | DB、承認ファイル（現行・旧形式）、journal のバイト列が不変。`Bridge` の書き込み件数が不変（競合プロセスの書き込み0件） |

**B. 実バイナリの試験**（`tests/cli.rs` の `todoist_cli_processes_are_refused_while_another_process_owns_the_writer`、両構成）

- Writer は子プロセス（`hold_todoist_writer_child`）が初期化し、そのまま保持する。ハーネス自身はロックファイルを一度も開かないので、親の FD が他の試験の子生成に継承されることはない。
- 新しい CLI プロセス（`CARGO_BIN_EXE`）の結果:

| 操作 | 終了コード・診断 |
| --- | --- |
| `--enable-writes`、`--enable-writes --scope recover-metadata`、`--disable-writes`、`--disable-writes --scope metadata`、`--migrate-state`、`--begin-restore` | 4、`busy`／`target_busy`（資格情報の参照前） |
| `--status` | 0（`pending=0`） |
| `--initialize` | 2、`already_initialized`（ロック不要の事前確認） |
| `--cancel-restore` | 2、`restore_not_started`（停止記録がないので、ロック前に停止） |
| `--apply`、`--recover` | 2、`notion_reader_identity_required`（下記の制約） |
| 保持プロセスの SIGKILL 後の `--disable-writes` | 0、`write_approval_disabled`（新しいプロセスがロックを再取得） |

DB は全操作の前後で不変で、停止記録も作られない。

### 送信試行・到達・適用の区別

「送信試行」は、子プロセスが Todoist の書き込み要求を送り、中継が受け取った件数。「到達」は、合成リモート（`Bridge`）が受け取ってコマンド記録（`commands`）に入った件数。「適用」は、`Bridge` がタスクの作成・変更として状態に反映した件数。`Bridge` は、受領を失った `item_add` の再送に対して保存済みの受領を返すだけで、タスクを新たに作らない（到達はするが、適用はしない）。

| 試験・プロセス | 送信試行 | 到達 | 適用 |
| --- | ---: | ---: | ---: |
| apply 競合：先行 apply（保留→転送） | 1 | 1 | 1 |
| apply 競合：親からの競合操作すべて | 0 | 0 | 0 |
| recover 競合：準備の apply（同じプロセス内、受領を失わせる） | 1（中継なし） | 1 | 1 |
| recover 競合：1つ目の先行 recover（保留中に SIGKILL、要求は破棄） | 1 | 0 | 0 |
| recover 競合：2つ目の先行 recover（保留→転送） | 1 | 1 | 0（同じ UUID の再送で、保存済みの受領を返す） |
| recover 競合：親からの競合操作すべて | 0 | 0 | 0 |
| 別 StateStore：1つ目の apply（保留中に SIGKILL、要求は破棄） | 1 | 0 | 0 |
| 別 StateStore：2つ目のディレクトリの apply（中継なし） | 1 | 1 | 1 |

破棄した要求は、実環境なら送信の途中や送信後の切断に当たり、「到達したかどうか分からない」結果になり得る。そのため、先行 recover の意図は結果不明のまま残り、同じ UUID で復旧する前提を保つ。試験では中継が `Bridge` へ転送しないので、到達0件が確定している。

### 実バイナリでの制約

製品バイナリには、Todoist・Notion を loopback に向ける経路がない（テスト専用 feature も追加しない）。apply・recover・dry-run は、Writer の取得より前に `reader_bot` の確認と資格情報（macOS Keychain）の読み込みを行う。そのため合成環境の実バイナリでは、apply・recover の Writer 競合まで到達できない。`tests/cli.rs` の合成設定は `notion_reader_bot_id` を持たないので、`notion_reader_identity_required` で止まり、資格情報には触れない。apply・recover の競合は、A の CLI 関数を別プロセスで実行する試験で検証した。CLI のディスパッチ（`run_cli` → `run`）と実バイナリの違いは、設定の読み込みと `Clients::load` などの資格情報の取得だけである。

### 計画ハッシュと承認の保護

- 先行の書き込みで計画が変わると、その前に取得したハッシュは apply・recover のどちらでも拒否された（`plan_hash_mismatch`、終了コード2）。新しいプレビューで取り直したハッシュだけが通る。
- 先行の保持中は、承認の発行・解除が `target_busy` で拒否され、承認ファイルは変化しない。

### 排他保証の限界（別 StateStore）

`a_second_state_directory_for_the_same_target_is_not_excluded` で否定例を確認した。

- 同じ Notion データソース・Todoist アカウント・プロジェクトに対して、`state_directory` だけを変えた2つ目の StateStore を初期化・承認した。
- 1つ目の StateStore の apply が Writer を保持して `item_add` を保留している間、同じディレクトリへの apply は終了コード4で拒否された。一方、2つ目のディレクトリからの apply は終了コード0で、独立した UUID の `item_add` を送信した。実運用なら、同じページに対する作成が2件 Todoist に届き得る。
- 1つ目には未解決意図（`pending=1`）が残る。2つ目はそれを知らない。

結論：現在の Writer lock は、`todoist-state.lock` を共有する1つの状態ディレクトリの中でしか排他しない。別ディレクトリ・別マシン（同じ対象を含む）の排他は保証しない。分散ロックは導入せず、「同一同期対象に対する稼働 StateStore は一つ」（AGENTS.md・TODOIST-STATE-RECOVERY.md）を運用制約として維持する。

### 回帰検証

すべて `TMPDIR="$(realpath "$TMPDIR")"` で実行した。

| 試験 | 結果 |
| --- | --- |
| 新規 `contention` 4件（全機能版 bin、子の入口を含む） | 単独30回すべて成功 |
| 新規の実バイナリ試験（通常版 `tests/cli.rs`） | 単独30回すべて成功 |
| bin 全体（全機能版） | 10回とも58成功・1件 ignored |
| `tests/cli.rs` 全体 | 通常版22件・全機能版27件が各10回すべて成功 |
| 全回帰（既定並列） | 通常版：lib 796・bin 39・`tests/cli.rs` 22・doctest 12、計869成功・4件 ignored。全機能版：lib 830・bin 58・`tests/cli.rs` 27・doctest 12、計927成功・4件 ignored。失敗0 |
| 静的チェック | `cargo fmt --all --check`、両構成の Clippy（`--all-targets -- -D warnings`）、`git diff --check` が成功 |

件数の増分：通常版は +2（`tests/cli.rs` の試験と子の入口）、全機能版は +6（`contention` の4件と、`tests/cli.rs` の2件）。

### 残存リスク

- 実バイナリでの apply・recover の競合は未検証（上記の制約）。CLI 関数の試験とは、資格情報の取得経路だけが異なる。
- 別 StateStore・別マシン間の排他はない（運用制約）。設定の `state_directory` の変更や DB の複製で、2つ目の稼働先が生まれ得る。
- 競合の試験は loopback 環境で行った。Todoist・Notion の実 API での競合は未検証（Phase 3E-5D 以降）。
- `tests/cli.rs` は、ハーネスがロックを開く既存の試験（`initialize`・`open_writer` を使うもの）で、5C-1B と同じ FD 継承が理論上は起こり得る。今回追加した試験はハーネスでロックを開かない。
- Windows・Linux では未実行。

### 変更ファイル（未コミット）

| ファイル | 内容 |
| --- | --- |
| `src/cli/todoist/tests/loopback/contention.rs`（新規） | 子プロセスの入口、中継、競合試験3件 |
| `src/cli/todoist/tests/loopback.rs` | `mod contention;` を追加 |
| `tests/cli.rs` | Writer 保持用の子の入口と、実バイナリの競合試験 |
| `docs/HANDOFF.md` | 5C-1B のコミット記録と 5C-2 の記録 |

## Phase 3E-5C-3：外部変更・計画失効・競合保護（2026-11-30、承認済み）

macOS 26、Apple M2、Rust 1.97.1。5C-2 を `c9ca4c2` でコミットした後に実施した。既存実装の監査と、不足する合成試験の追加だけで、製品コードは変更していない。未コミット。実 API・資格情報（Keychain）には触れていない。

### 再照合の仕組み（監査結果）

`src/todoist_sync/integrated/execution.rs` の `apply_reviewed_at` と `apply_writes`。

1. Writer を取得し、Notion と Todoist を取得し直す（`Capture::read`）。このプレビューのハッシュがレビュー済みのハッシュと違えば `PlanChanged` で止まる。上限、承認（`authorize`）、Notion Writer の有無も、ここで確認する。
2. 新規の書き込み（`NewWrites`）では、**各書き込みの直前**にもう一度取得する。
   - 1件目：計画ハッシュの全体が一致すること。
   - 2件目以降：`verify_remaining` で次の一致を求め、違えば `PlanChanged` で止まる。
     - 認証主体・隔離・保護状態・復旧候補（`same_isolation`）が同じ
     - アクティブなタスク ID の集合が期待どおり
     - 上限内で、ラベル所有権の取り消しがない
     - 未処理の行が当初と完全に一致する
     - 処理済みの行が期待した結果（タスク ID・Notion の観測・完了状態・基準）になっている
3. 作成を含む場合は、最後の書き込みの後にもう一度取得し、作成した行だけ基準を初期化する（`repreview_required`）。
4. 復旧では、送信の直前に取得し直し、ハッシュの一致を求める（`run_recovery`）。完了の初回送信は、直前に子孫を読み直す（`initial_send_rechecks_new_manual_children_immediately_before_send`）。
5. 取得のたびに、読み取りボット（`/v1/users/me`）・Todoist アカウント・プロジェクト・完了 Writer の主体を確認し直す（`Identity`）。計画には `active_tasks` と `project_capacity` が含まれる。

### 既存の試験で確認済みだった範囲

| 区分 | 代表的な既存の試験 | 確認内容 |
| --- | --- | --- |
| 計画ハッシュの不一致 | `integrated_plan_hash_changes_for_edits_and_authentication_without_touching_state`、`reviewed_hash_mismatch_precedes_readback_and_any_local_ownership_changes`、`reviewed_matching_hash_applies_and_mismatched_source_sends_nothing`、loopback の `plan_hash_mismatch` | Notion のタイトル変更・認証主体の変更で送信0件、DB 不変 |
| プレビュー後の変更 | `moving_completing_or_changing_task_structure_blocks_an_approved_update`、`fresh_notion_course_and_status_are_checked_even_with_same_last_edited_time`、`prepared_update_with_changed_expected_value_stays_unsent` | 旧 apply の経路で、移動・完了・構造の変更、授業・状態の変更、準備済み更新の期待値の変更で送信しない |
| 複数操作の途中 | `integrated_remaining_set_rejects_both_a_changed_row_and_an_unapproved_new_row`、`isolation_counts_the_full_write_batch_and_rechecks_between_operations`、`integrated_unknown_stops_following_operations_and_keeps_saved_uuid`、loopback `cli_approval_lock_and_apply_lock_exclude_each_other_and_changed_batch_stops` | **Notion 側**で後続の行が変わる・新しい行が追加されると、先行は確定、後続は未実行、`partial`（終了コード3）・`repreview_required` |
| 管理値・所有権 | `only_differing_managed_fields_are_updated_and_a_local_edit_is_held`、`previous_label_ownership_controls_removals_and_manual_labels_are_kept`、`missing_edited_or_duplicated_description_lines_are_held`、`unowned_matching_labels_are_ambiguous_even_for_alternate_casing`、`a_removed_owned_label_is_not_reclaimed_when_reintroduced_manually` | 計画の段階で、利用者の編集・手動ラベル・説明を保護する |
| 完了・再開・階層 | `completion::observation::tests` 一式、`todoist_apply::tests::initial_send_rechecks_new_manual_children_immediately_before_send`、`newly_detected_manual_child_in_later_page_blocks_send`、`active_hierarchy_detects_transitive_descendants…`、`agreement_changes_and_reopen_conflicts_precede_metadata` | 完了・再開・子孫・祖先の変化で保留し、送信直前に子孫を再確認する |
| 新しい未解決意図・復旧候補 | `reviewed_pending_state_and_replay_expiration_change_the_hash_without_mutation`、`recovery_selection_rejects_new_priority_lost_readback_and_incomplete_listing`、`integrated_recovery_replay_window_changes_hash…`、`isolation_process_restart_prioritizes_new_intent_and_preserves_original` | 意図・再送期限・復旧候補の変化でハッシュが変わり、未レビューの復旧を実行しない |
| 方向別承認・上限 | `integrated_review_policy_keeps_a_disabled_direction_held`、`integrated_missing_scope_or_limit_blocks_the_whole_batch`、`capacity_and_change_limits_block_the_entire_plan`、`after_recovery_new_plan_requires_its_own_approval`、`reviewed_recovery_needs_approval_and_cannot_apply_the_background_plan` | 承認の不足・上限の超過で全体を停止。通常承認と復旧承認を区別 |
| 承認の束縛・主体 | CLI `scoped_approval_is_bound_to_policy_authentication_target_and_database`、loopback `cli_only_requests_writer_when_needed_and_rejects_missing_or_wrong_writer`（読み取りボット・Writer の主体の不一致）、lib `todoist_apply::tests::project_becoming_public_or_shared_after_approval_stops_before_send` | 旧ポリシー・完了の上限・読み取りボット・DB の複製で承認が Stale。主体の不一致、公開・共有への変化で停止 |

不足していたのは、**Todoist 側**の外部変更（プレビュー後と複数操作の途中）、プレビュー後の Notion の期限・完了、容量の変化、承認と書き込み方向・メタデータの上限・同期対象・完了 Writer との束縛だった。

### 追加した試験

**`src/todoist_sync/integrated/execution/external_change_tests.rs`**（lib。既存の `Fixture`・`Remote` を再利用し、スクリプトの任意の応答の直後に Todoist の合成状態を書き換える `then_change` を使う）。前提は、通常の承認済み apply で作成・紐付けた2件（TaskA・TaskB、基準あり）。

| 試験 | 変更 | 結果 |
| --- | --- | --- |
| `todoist_edits_between_preview_and_apply_stop_before_any_send` | プレビュー後、適用の再取得の前に TaskA を変える：管理値（タイトル）の手動変更、説明の書き換え、別プロジェクトへの移動、削除、完了、TaskB の子にする | 6種とも `PlanChanged`、`repreview_required`、送信0件、DB のバイト列が不変 |
| 同上 | 手動ラベルの追加 | 計画は変わらず（管理外のラベル）、承認済みの更新（タイトル）が実行される。送信内容に `labels` は含まれず、手動ラベルは残る |
| `notion_edits_between_preview_and_apply_stop_before_any_send` | Notion のタイトル再変更、期限の追加、完了 | 3種とも `PlanChanged`、送信0件、DB 不変 |
| `todoist_edits_after_the_first_update_stop_the_second_and_add_nothing` | 2件の更新を承認し、1件目（TaskA）の確定後・2件目の送信前に TaskB を上と同じ7種で変える | 手動ラベル以外の6種：`PlanChanged`、1件目は Confirmed で管理値を保持、2件目は NotExecuted、`repreview_required`。追加の送信なし（記録は作成2＋更新1のみ）、未解決意図0、TaskB の紐付け・管理値は不変。再プレビューはハッシュが変わり、TaskB を再作成しない。説明以外の5種は TaskB の操作の種類も変わる。説明の書き換えは、管理外の説明なので同じ更新が再提示されるが、観測が変わるので慎重側に停止する。手動ラベル：2件目も実行され、`labels` を送らず手動ラベルが残る |
| `notion_priority_and_course_edits_between_preview_and_apply_stop_before_any_send`（最終レビュー時に追加） | 対応付けた優先度（`high`→4）の設定、授業の改名 | 2種とも `PlanChanged`、`repreview_required`、送信0件、DB 不変。既存の授業変更の試験は旧 apply の経路だけで、優先度のプレビュー後の変更は試験がなかった |
| `capacity_reached_between_preview_and_apply_or_mid_batch_stops_creation` | アクティブ198件で作成2件を承認し、プレビュー後、または1件目の作成後に、外部で101件追加して容量（300）を超えさせる | どちらも `PlanChanged`（アクティブ件数は計画の一部で、上限判定の前にハッシュまたは未処理分の照合で止まる）。作成はそれぞれ0件・1件 |

**`src/cli/todoist/tests.rs` の `approvals_do_not_cover_changed_directions_limits_target_or_writer`**（bin）

- 6種の承認を発行した後、設定の次のいずれかだけを変えて評価すると、6種すべてが Stale・認可0になる：書き込み方向（`to_notion`）、作成上限、更新上限、Todoist プロジェクト、Todoist アカウント、完了 Writer のボット ID。
- 評価だけでは承認ファイルを書き換えない。元の設定では6種とも Current のまま。

### API 書き込み件数

| 試験 | 外部変更の後の書き込み |
| --- | --- |
| プレビュー後の変更（手動ラベル以外の11種） | 0件 |
| プレビュー後の手動ラベル追加 | 承認済みの更新1件（`labels` なし） |
| 途中の変更（手動ラベル以外の6種） | 1件目の承認済み更新1件だけ。2件目は送信なし |
| 途中の手動ラベル追加 | 承認済みの更新2件（どちらも `labels` なし） |
| 容量（プレビュー後／途中） | 0件／1件目の作成1件だけ |

### 外部変更時の停止条件（まとめ）

- プレビューから適用まで：適用の最初の取得で、計画ハッシュが一致しなければ `PlanChanged`（DB・リモートとも無変更）。ハッシュには、各行の操作・観測・基準・意図、`active_tasks`、`project_capacity`、上限、方向、主体が入る。
- 複数操作の途中：各書き込みの直前に取得し直し、`verify_remaining` の条件が崩れれば、その時点で停止する。確定済みの操作は保持し、後続は `NotExecuted`。新しい行や復旧候補を、当初の計画に追加して実行しない。CLI は `partial`（終了コード3）と `repreview_required` を返す。
- 管理外の値（手動ラベル）の変化だけでは止まらない。その場合も、承認済みの差分だけを送り、手動の値を送らない。

### 承認・設定・資格情報の競合（調査結果）

| 対象 | 実装 | 評価 |
| --- | --- | --- |
| 書き込み方向・操作上限・同期対象・読み取りボット・完了 Writer・旧ポリシーの変更 | 承認の文脈（`approval.rs` の `Context`）が、ポリシーの版、メタデータのポリシー（対象・プロパティ・マッピング・上限）、対象、読み取りボット、完了 Writer、完了上限、方向、DB の正規パスと作成時刻のハッシュを持つ | 変更後の設定では Stale（既存の試験と今回の試験）。設定は各 CLI プロセスの開始時に1回だけ読む。実行中に設定ファイルが変わっても、実行中のプロセスは読み込み時の設定と承認で一貫して判定する |
| 通常承認と復旧承認 | scope ごとに別々の承認。recover は復旧フェーズと復旧 scope を要求 | 既存の試験で確認済み |
| 認証主体の変更 | 取得のたびに主体を確認し、計画ハッシュにも含める | 主体が変わると `PlanChanged` または主体の不一致で停止（既存の試験） |
| 同じ主体の資格情報の交換 | 承認はトークンに結び付かない。登録（`--register-token`、`--register-reader`、`--register-writer`）は、保存前に新しいトークンの主体を設定（アカウント ID・ボット ID・Writer の主体）と照合する | 同じ主体なら承認とハッシュはそのまま有効。設計どおり。別の主体のトークンは登録時に拒否される |
| 実行中の資格情報の更新 | 登録は Writer lock を取らない。実行中のプロセスは、開始時（Notion・Todoist）と apply の最初のプレビュー後（完了 Writer）に読んだトークンをメモリに保持する | 実行中のプロセスは影響を受けない。完了 Writer だけは別の時点で読むが、取得のたびに主体を確認するので、主体が変われば停止する。古いトークンが Todoist・Notion 側で失効すると `Unauthorized` で停止し、送信中なら結果不明として既存の復旧に入る |

修正が必要な問題は見つからなかった。

### 残る競合窓

- **現在の再照合で防げるもの**：プレビューから適用まで、および複数操作の間に起きた、計画（操作・観測・件数・主体・意図）を変える外部変更のうち、**各書き込みの直前の再取得より前に起きたもの**。手動ラベルなど計画に影響しない変更は止めないが、送らない。
- **再照合の後の窓**：各書き込みの直前の取得（Notion の取得が先、Todoist の取得が後）の開始から、Todoist・Notion がその書き込みを反映するまで。この間の外部編集は検出できない。完了の初回送信は直前に子孫を読み直すので、子孫についての窓は短い。
- **条件付き更新**：Todoist の `item_update` と Notion の `PATCH /v1/pages` に、版や ETag を前提とする条件付き更新は、このコードでは使っていない。API 側で利用できるかは今回確認していない（実 API・外部文書への接続は行っていない）。原子的な「確認して書く」は保証できない。
- **誤更新を完全には防げないケース**（窓の中で同じタスクが編集された場合）:
  - 管理値（タイトル・期限・優先度）を利用者が変えた直後に、承認済みの更新が上書きする（失われた更新）。
  - ラベルの更新は、観測した手動ラベルを含むリスト全体を送る。窓の中で追加された手動ラベルは消え得る。
  - 説明の更新は、管理行を置き換えた説明全体を送る。窓の中の説明の編集は失われ得る。
  - Notion の完了は状態プロパティだけを PATCH する。窓の中の状態の変更は上書きされ得る。
- **読み戻しで検出できる範囲**：書き込みの後に入った編集は、読み戻しが管理値と一致しないので確定させず、`needs_review` 等で止まる。書き込みの前に入って上書きされた編集は、読み戻しが期待値と一致するので検出できない。
- 窓を狭めるには、送信の直前に対象タスクを個別に読み直す方法がある。ただし要求数が増え、窓もなくならない。性能・要求数の評価と合わせて 5E 以降で検討する。

### 回帰検証

すべて `TMPDIR="$(realpath "$TMPDIR")"` で実行した。

| 試験 | 結果 |
| --- | --- |
| 新規 `external_change_tests` 4件（lib） | 20回すべて成功 |
| 新規 `approvals_do_not_cover_changed_directions_limits_target_or_writer`（bin） | 20回すべて成功 |
| 全回帰（既定並列） | 通常版：lib 800・bin 40・`tests/cli.rs` 22・doctest 12、計874成功・4件 ignored。全機能版：lib 834・bin 59・`tests/cli.rs` 27・doctest 12、計932成功・4件 ignored。失敗0。毎回 doctest まで実行 |
| 静的チェック | `cargo fmt --all --check`、`git diff --check` 成功。両構成の Clippy は、初回に新規試験の型（`type_complexity`）で失敗したため、型の別名に直して再実行し成功。修正後に bin を両構成で再実行し、40成功・59成功（各1件 ignored） |

件数の増分（5C-2 比）：通常版は +5（lib 4、bin 1）、全機能版は +5（lib 4、bin 1）。

最終レビュー時に `notion_priority_and_course_edits_between_preview_and_apply_stop_before_any_send` を追加し、`external_change` の5件を通常版 lib で実行して成功した。全回帰は再実行していない（指示により）。期待件数は通常版875件・全機能版933件（各4件 ignored）。

### 最終レビューでの確認

| 項目 | 結果 |
| --- | --- |
| Notion の優先度・授業の変更による計画失効 | 既存の授業変更の試験は旧 apply の経路だけだった。統合経路の試験を追加し、確認した |
| 複数操作の途中の手動ラベル追加 | 後続の承認済み更新は実行され、`labels` を送らず、手動ラベルは残る（既存の今回試験） |
| 停止時の追加実行 | 未レビューの操作・新しい意図は追加されない。DB のバイト列、送信記録、未解決意図0件で確認 |
| 通常承認と復旧承認の区別 | 製品コードは無変更。既存の試験（`reviewed_recovery_needs_approval_and_cannot_apply_the_background_plan`、`after_recovery_new_plan_requires_its_own_approval`、loopback の `metadata_recovery` 不足の拒否）で維持 |
| 原子性の記述 | 再取得の後の窓は検出・防止できないと記述。条件付き更新は未確認と明記 |

### 残存リスク（5C 終了時点）

- Todoist・Notion API 側の条件付き更新（版・ETag を前提とする更新）の対応状況は未確認。5E で公式仕様と性能を合わせて評価する。
- 最後の読み取りの後に発生し、こちらの書き込みで上書きされた外部編集は検出できない（読み戻しが期待値と一致するため）。
- 同じ主体の資格情報に交換しても、承認は維持される（承認はトークンに結び付かない）。
- 実行中のクライアントは、すでに読み込んだ資格情報を保持する。運用上、資格情報の交換は同期を停止してから行う。
- 別 StateStore・別マシン間の排他はない（単一稼働 StateStore の運用制約）。
- 最新の 5C 関連の変更（5C-1B のテスト基盤、5C-2・5C-3 の試験）は、Windows・Linux で未検証。

### 変更ファイル（未コミット）

| ファイル | 内容 |
| --- | --- |
| `src/todoist_sync/integrated/execution/external_change_tests.rs`（新規） | 外部変更の試験5件 |
| `src/todoist_sync/integrated/execution/tests.rs` | 上のモジュールの登録 |
| `src/cli/todoist/tests.rs` | 承認の束縛の試験1件 |
| `docs/HANDOFF.md` | 5C-2 のコミット記録と 5C-3 の記録 |

## Phase 3E-5C-W：Windows での 5C 全体の回帰検証（2026-11-30、承認済み）

HEAD `8f699c2`（開始時の作業ツリーはクリーン）で実施した。製品コード・テストコードは変更していない。`--ignored`、実 API、実資格情報、`local/` には触れていない。対象は 3E-5W と同じく core の Rust 回帰だけ。

### 実行環境

Windows 11 Home 10.0.26200、`x86_64-pc-windows-msvc`、rustc・cargo 1.97.1、clippy 0.1.97、rustfmt 1.9.0。依存は既存のキャッシュで `--offline` 解決。ビルド先は 3E-5W と同じく `target/w5-default`（通常版）と `target/w5-all`（全機能版）に分けた。コマンドは Git Bash から実行した。

### 静的チェックと全回帰

`cargo fmt --all --check`、両構成の Clippy（`--all-targets -- -D warnings`）、`git diff --check`（作業ツリーと `d706e86..HEAD`）はすべて成功。全回帰は `cargo test --locked --offline`（全機能版は `--all-features`）を既定並列で各1回。

| 対象 | 通常版 | 全機能版 | 3E-5W からの増分 |
| --- | --- | --- | --- |
| lib | 801成功・1件 ignored | 835成功・1件 ignored | +6／+6（再現試験1、外部変更5） |
| bin | 40成功 | 64成功 | +1／+5（承認の束縛1、全機能版は `contention` 4） |
| `tests/cli.rs` | 14成功 | 20成功 | +2／+2（実バイナリの競合試験と子の入口） |
| doctest | 12成功 | 12成功 | 0 |
| 合計 | **867成功・1件 ignored・失敗0** | **931成功・1件 ignored・失敗0** | +9／+13 |

ignored は両構成とも `windows_moodle_tls::tests::windows_saved_moodle_crl_offline`。増分は macOS の 5B-3C-3（866／920）から 5C-3 の期待件数（875／933）への増分 +9／+13 と一致する。OS 間の件数差は、3E-5W に記した OS 別の `cfg` によると考えられる（1件単位の照合は未実施）。

### 重点反復

`--test-threads=4`、各構成5回。libtest の部分一致で、lib と bin は1回の `cargo test --lib --bins`、`tests/cli.rs` は別の `cargo test --test cli` で実行した。

以下の略記を使う。`state::` は `todoist_sync::state::tests::`、`apply::` は `todoist_sync::apply::tests::`。

| 区分 | フィルタ | 通常版（lib／bin／cli） | 全機能版（lib／bin／cli） |
| --- | --- | --- | --- |
| spawn gate | `writer_reopen_survives_concurrent_child_spawns` | 1／0／0 | 1／0／0 |
| Writer lock | `state::process_lock_excludes_writers_but_allows_preview_and_releases_after_exit`、`state::hold_writer_in_child`、`state::failed_initialization_does_not_publish_a_partial_database`、`state::completion::only_explicit_migration_upgrades_v1_and_uses_the_writer_lock`、`apply::integrated_tests::integrated_apply_fails_before_network_when_a_distinct_process_holds_the_writer`、`apply::integrated_tests::integrated_lock_child`、`apply::approval_scope_and_store_failures_stop_before_any_send`、`apply::reviewed_preview_does_not_return_a_hash_on_incomplete_acquisition_and_detects_writer_contention`、`restore_stop_cannot_start_while_apply_or_recover_owns_the_writer`、`cli_approval_lock_and_apply_lock_exclude_each_other_and_changed_batch_stops`、`cli_hot_journal_respects_writer_held_by_another_process`、`restore_stop_serializes_with_an_approval_issuer` | 9／2／0 | 9／3／0 |
| CLI プロセス間の競合 | `cli::todoist::tests::loopback::contention::`。`tests/cli.rs` は `todoist_cli_processes_are_refused_while_another_process_owns_the_writer`、`hold_todoist_writer_child`、`todoist_restore_stop_is_enforced_by_new_cli_processes`、`a_second_process_is_rejected_and_a_killed_process_releases_the_lock`、`hold_test_lock_child` | 0／0／5 | 0／4／5 |
| 強制終了・ロック再取得 | `apply::integrated_tests::crash_tests::`、`cli::todoist::tests::journal::`、`restore_stop_survives_a_kill_between_revoking_the_two_approval_files` | 41／5／0 | 41／5／0 |
| 外部変更 | `apply::integrated_tests::external_change_tests::` | 5／0／0 | 5／0／0 |
| 計画ハッシュ不一致 | `integrated_plan_hash_changes_for_edits_and_authentication_without_touching_state`、`integrated_recovery_replay_window_changes_hash_without_creating_or_sending`、`integrated_remaining_set_rejects_both_a_changed_row_and_an_unapproved_new_row`、`reviewed_hash_mismatch_precedes_readback_and_any_local_ownership_changes`、`reviewed_matching_hash_applies_and_mismatched_source_sends_nothing`、`reviewed_pending_state_and_replay_expiration_change_the_hash_without_mutation` | 6／0／0 | 6／0／0 |
| 承認失効 | `approvals_do_not_cover_changed_directions_limits_target_or_writer`、`scoped_approval_is_bound_to_policy_authentication_target_and_database`、`status_and_revocation_are_offline_and_legacy_approval_remains_stale`、`cli_only_requests_writer_when_needed_and_rejects_missing_or_wrong_writer`、`integrated_missing_scope_or_limit_blocks_the_whole_batch`、`integrated_review_policy_keeps_a_disabled_direction_held`、`reviewed_recovery_needs_approval_and_cannot_apply_the_background_plan`、`after_recovery_new_plan_requires_its_own_approval`、`project_becoming_public_or_shared_after_approval_stops_before_send` | 5／3／0 | 5／4／0 |

上の区分に加えて `cli::todoist::tests::` 全体（bin）を指定した。区分の間には重複がある。重複を除いた実行件数は、通常版が lib 66・bin 23・cli 5（計94件）、全機能版が lib 66・bin 38・cli 5（計109件）。`hold_*`・`*_child` は子プロセスの入口で、件数に含む。

| 構成 | 件数 | 1〜5回目 | 1回の所要時間 |
| --- | ---: | --- | --- |
| 通常版 | 94 | 5回とも成功、失敗0 | 約36秒 |
| 全機能版 | 109 | 5回とも成功、失敗0 | 約54〜58秒 |

### `Busy` の区別

`AM_BUSY_DIAG` で lib の `Busy` を記録した。

| 実行 | `flock` | `flock_shared` | SQLite（注入） | `flock_notion` | 計 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 全回帰・通常版 | 24 | 4 | 7 | 84 | 119 |
| 全回帰・全機能版 | 24 | 4 | 7 | 86 | 121 |
| 重点反復（両構成の各回） | 24 | 4 | 7 | 0 | 35 |

- すべて成功した試験からの記録で、**予期しない `Busy` は0件**。重点反復は10回とも試験名ごとの内訳が同じだった。
- `flock`・`flock_shared` は排他を検証する試験と、その子プロセス（`sync_process_child`）。SQLite は `sync_process_child` の COMMIT 失敗の注入（`DatabaseBusy`、拡張コード5）。
- `flock_notion` は、Notion 側 `TargetLock` の保持中の再取得が `Busy` になることを試験が期待する箇所と、`webclass_browser` の Profile 排他試験。全機能版の +2 は feature 限定の Moodle trial 試験2件。
- 総数は macOS の 5C-1B の記録（119件・121件）と同じ。
- bin と `tests/cli.rs` は lib の `cfg(test)` が効かず記録が出ない。意図的な競合は、それを検証する試験の成功で確認した。

### Windows 固有の問題と残存リスク

- コンパイル・実行とも Windows 固有の問題は観測されなかった。終了後にテストプロセスは残っていない。
- spawn gate の試験は成功したが、ゲートを外した対照は実行していない。この結果だけでは、Windows にゲートが必要かどうかは分からない。
- 全回帰は各構成1回だけで、低頻度の競合がないことは保証しない。
- 5C の残存リスク（条件付き更新の未確認、再照合後の競合窓、実バイナリの apply・recover の競合、別 StateStore・別マシンの排他なし、実 API 未検証）と、Linux 未検証は変わらない。

## Phase 3E-5D：実環境の所有権保護と管理ラベルの合成テスト（2026-11-30、レビュー済み）

実環境の観測と手順は [TODOIST-OWNERSHIP-VERIFICATION.md](TODOIST-OWNERSHIP-VERIFICATION.md) に記録した。実環境の操作はユーザーが行い、作業エージェントは実 API、`local/`、資格情報にアクセスしていない。

- D0〜D6 と D8 を実施。D7（完全削除、データソース間の移動）は実施していない。
- アプリの書き込みは Todoist の作成4件と更新1件で、すべて `confirmed`。Notion の書き込み、完了同期、復旧送信は0件。
- 終了時は紐付け5件、確定済み操作11件、未解決0件、`unchanged` 5件、保留0件、全承認 `missing`、全方向 false。
- D3-d（所有する授業ラベルの手動削除）は dry-run の観察だけで、適用していない。

### 追加した合成テスト

`src/todoist_sync/integrated/execution/label_ownership_tests.rs` の5件。製品コードは変更していない。試験側の変更は、`Fixture` に授業名の指定を追加、`then_change` を `pub(super)` に変更、モジュールの登録。

| 試験 | 確認内容 |
| --- | --- |
| `removed_course_label_preview_changes_nothing_without_the_reviewed_approval` | dry-run・承認なし・違うハッシュで DB 不変。取り消し前に付け直すと所有権を維持 |
| `revoked_course_label_is_added_again_by_a_separate_approval_and_then_owned` | 取り消し → 再プレビュー → 別の承認で付け直し、手動ラベル保持、読み戻し後の所有権、冪等性、授業解除 |
| `label_ownership_is_not_recorded_until_the_readback_matches` | 応答消失と読み戻し不一致では所有権を記録しない |
| `manually_restored_label_after_revocation_is_not_claimed_again` | 手動で付けた同名ラベル（大文字小文字違いを含む）を取り直さない |
| `course_changed_after_revocation_adds_only_the_new_course_label` | 授業変更後は新しい授業のラベルだけ |

現行実装は候補方針と一致し、レビューで授業ラベルの正式な仕様として採用した（2026-11-30、製品コードの変更なし）。仕様と既知の影響は上記文書の4節に記した。

### 検証

Windows 11、rustc 1.97.1、`--locked --offline`、ビルド先は `target/w5-default`・`target/w5-all`。

| 対象 | 通常版 | 全機能版 |
| --- | --- | --- |
| lib | 806成功・1件 ignored | 840成功・1件 ignored |
| bin | 40成功 | 64成功 |
| `tests/cli.rs` | 14成功 | 20成功 |
| doctest | 12成功 | 12成功 |
| 合計 | 872成功・1件 ignored・失敗0 | 936成功・1件 ignored・失敗0 |

5C-W から両構成とも +5（追加した試験）。関連試験（`--lib -- label owned ownership integrated_tests::`）は両構成とも102件成功。追加した5件は通常版で5回反復してすべて成功。`cargo fmt --all --check`、両構成の Clippy（`--all-targets -- -D warnings`）、`git diff --check` は成功。ignored は `windows_moodle_tls::tests::windows_saved_moodle_crl_offline` で、実行していない。

最終差分レビューで試験の補助コメント1行を直した。全回帰は再実行せず、fmt、両構成の Clippy、関連試験11件（`label_ownership_tests`、`external_change_tests`、既存の取り消し試験）を両構成で実行して成功した。上の表は直す前の全回帰の結果である。試験は `4f5249d` でコミットした。

### 5E・5F の評価項目（5D から）

どちらも**コードの確認だけ**で、専用の試験も実環境の観測もない。授業ラベルの仕様は採用済みで、ここで評価するのは運用への影響と、変更が必要かどうかである。

| 項目 | 現行の動き | 評価すること |
| --- | --- | --- |
| `local_state` による他の課題の処理延期 | 取り消し待ちや基準更新が1件でもあると、計画全体が `local_state` になる（`integrated/execution/preview.rs` の段階選択）。適用は取り消しと基準更新だけを行い（`apply_local`）、他の課題の作成・更新・完了は次のプレビュー以降になる | 定期実行で必要になる実行回数と承認、利用者がラベルを繰り返し外す場合に他の課題が遅れ続けないか |
| 更新上限による所有権取り消しの停止 | 取り消し時点の計画にある付け直し候補も更新件数に数える。上限を超えると、適用は段階の処理より前に `limits_exceeded` で止まり（`apply_reviewed_at`）、リモートに書き込まない取り消しも行われない | ローカルの取り消しを上限の対象にするか。複数件を同時に外した場合に進める方法があるか |

変更する場合は、承認・計画ハッシュ・上限の扱いが変わるので、理由を示してレビューを受ける。

## Phase 3E-5E-0：性能・API 消費量の現状調査（2026-11-30、承認済み）

`331582e` で調査と計画だけを行った。製品コード・テストコードは変更していない。実 API、資格情報、`local/`、実 StateStore には触れていない。詳細は [TODOIST-PERFORMANCE-PLAN.md](TODOIST-PERFORMANCE-PLAN.md)。想定する運用（Ubuntu の自宅サーバー、暫定 5 分間隔、Todoist Free）は未確定で、定期実行の仕組みは Todoist 同期にまだない。

### 調査結果の要約

以下はコードから導いた内容で、専用の試験はない（要求数の式だけは既存の合成試験と一致）。

- 全体取得（Capture）は Notion が `3 + ceil(N/100) + ceil(C/100)`、Todoist が `2 + ceil(T/200) + K` 要求。K は個別 GET が必要な紐付けで、完了済み・消失・対象外がすべて含まれる。紐付けは削除されないので K は減らない。
- 適用は書き込み 1 件ごとに Capture をやり直す。`to_notion` 有効の apply は変更がなくても Capture が 1 回多い。
- 5 分間隔・変更なし・dry-run だけの試算（仮定の件数）で、Todoist の日量は K = 0 で約 900、K = 100 で約 3 万、K = 1,000 で約 29 万。レート制限は未確認なので可否は判断していない。
- Todoist の個別 GET の失敗（429 を含む）は Capture を中断せず保留にして続ける。安全側だが、流量制限中に要求が増える。
- `local_state` はすべての取り消しと基準更新を 1 回の apply で処理し、他の書き込みは次の計画になる。毎周期再発生する場合や基準の保存が失敗し続ける場合は停滞する。
- 上限超過はローカルの基準更新・取り消しを含む全操作を止め、定期実行だけでは解消しない。取り消しだけを上限の対象外にしても、付け直し候補が残るので解消しない。
- StateStore に削除・圧縮の機構はない。
- [完了同期設計](TODOIST-COMPLETION-SYNC.md) §3・§4 の「矛盾時の回数制限付き再取得」は、`Capture::read` に見当たらない。**文書とコードの差としてレビューで扱いを決める**。

### 検証

Windows 11、`--locked --offline`、通常版、ビルド先 `target/w5-default`。要求数を検証する既存の合成試験 6 件（`integrated_*_measures*` ほか）が成功した。全回帰、Clippy、fmt はコード変更がないので実行していない。StateStore の容量と `EXPLAIN QUERY PLAN` は、リポジトリ外の Python スクリプトと合成データで確認した参考値である。

### 次の工程

5E-0 は承認され、5E-1 を実施した（下記）。

## Phase 3E-5E-1：ベンチマーク基盤（2026-11-30、承認済み）

`331582e` の上で実施した。**製品コードは変更していない**。追加はテストコードと文書だけで、未コミット（5E-0 の文書を含む）。実 API、資格情報、`local/`、実 StateStore には触れていない。公開の公式 API 文書は参照した。詳細は [TODOIST-PERFORMANCE-PLAN.md](TODOIST-PERFORMANCE-PLAN.md)。

### 追加したもの

- ベンチマーク基盤（`src/todoist_sync/integrated/execution/bench.rs` と `bench/`）。`AM_BENCH` を設定した場合だけ測定する。起動方法と指標は同文書 §6。
- 要求数の検証: ライブラリ層 15 件（両構成）、CLI 層 3 件（全機能版、`cli/todoist/tests/loopback/counts.rs`）。時間の判定はない。5E-0 の式と一致しないケースはなかった。
- 矛盾する観測の試験 4 件（`contradiction_tests.rs`）。
- 既存テストコードの小変更: 授業ページの雛形の公開、`Bridge` の要求記録、モジュール登録。

### 結果の要点

- 設計の「回数制限付きの再取得」は**未実装**（設計漏れではなく実装漏れ）。矛盾は常に保留・停止で、安全性の問題は見つからなかった。文書も実装も変えていない。現行の保留を正式な方針にする案を推奨し、決定はレビュー待ち（§11）。
- 公式文書: Todoist の Sync は利用者ごとに 15 分で完全同期 100 回・部分同期 1,000 回。REST の制限、条件付き更新は記載なし。個別 GET はアクティブなタスクを返すと記載（完了タスクの 200 は実測への依存）。Notion は接続ごとに 180 要求/分（Business・Enterprise 以外）。
- 現行実装は Notion の 429 `public_api_request_blocked`（再試行しないと記載）を区別しない。製品コードは変えていない。
- 測定できないもの: クライアント側の API 待機と純粋なローカル処理の分離、サーバーに届かない送信試行、CLI の Notion 完了の apply。

### 検証

Windows 11、rustc 1.97.1、`--locked --offline`、ビルド先は `target/w5-default`・`target/w5-all`。全回帰は既定並列で各構成 1 回。

| 対象 | 通常版 | 全機能版 | 5D からの増分 |
| --- | --- | --- | --- |
| lib | 827成功・1件 ignored | 861成功・1件 ignored | +21／+21 |
| bin | 40成功 | 67成功 | 0／+3 |
| `tests/cli.rs` | 14成功 | 20成功 | 0 |
| doctest | 12成功 | 12成功 | 0 |
| 合計 | 893成功・1件 ignored・失敗0 | 960成功・1件 ignored・失敗0 | +21／+24 |

lib の増分は件数検証 15、矛盾の試験 4、`bench_run`・`bench_child` の入口 2。ignored は `windows_moodle_tls::tests::windows_saved_moodle_crl_offline` で、実行していない。新しい lib の試験 21 件は通常版で 10 回、CLI の件数試験 3 件は 5 回反復してすべて成功した。`cargo fmt --all --check`、両構成の Clippy（`--all-targets -- -D warnings`）、`git diff --check` は成功。

スモーク測定は release（20 回）と debug（3 回）を Windows PowerShell 5.1 から実行した（同文書 §6.7）。**Linux・macOS では未実行**で、メモリ取得の `cfg(linux)`・`cfg(macos)` 部分はコンパイルも確認していない。

### 次の工程

5E-1 は承認され、下記の最終レビューを行った。

## Phase 3E-5E-1 最終レビュー・仕様確定・コミット（2026-11-30）

### 仕様の確定

矛盾する観測は案 A を正式採用した。同じ Capture 内で読み直さず、書き込まずに保留・停止し、次の同期で観測し直す（HTTP の再試行は別）。[完了同期設計 §3](TODOIST-COMPLETION-SYNC.md#矛盾する観測の扱い)・§4 を直した。製品コードは変えていない。矛盾 1 件が他の Todoist 完了候補も保留にする挙動は 5E-3・3E-5F で評価する。

### レビュー結果

- 追加したコードはすべてテストビルド限定（lib は `todoist_sync::apply` の `#[cfg(test)]` 配下、bin は `cli::todoist` の `#[cfg(test)]` と `synthetic-https-fixture` の配下）。
- 接続先はループバックだけ（クライアントが loopback 以外を拒否し、proxy を使わない）。ID・トークン・課題名はすべて合成値。
- 件数の検証に経過時間の判定はない。タイムアウトの 1 件は、クライアント 2 秒に対してサーバーが 3 秒保持する構成で、時間の上限は assert しない。
- 通常版の増加 21 件は、件数検証 15、矛盾の試験 4、`bench_run`・`bench_child` の入口 2。全機能版の増加 24 件は、これに CLI の件数試験 3 を加えた数。
- 直した点（テストコードのみ）: 合成サーバーの応答処理が失敗しても気付けない場合があったので、記録を読む時点で失敗にした（一時的な試験で確認し、試験は残していない）。空の `AM_BENCH` を未指定として扱う。コメント 2 箇所を実際の意味に合わせた。

### コミット

| 内容 | メッセージ |
| --- | --- |
| テスト: ベンチマーク基盤（`bench.rs`、`bench/`）、件数の検証（`loopback/counts.rs`）、矛盾の試験（`contradiction_tests.rs`）、既存テストコードの小変更 | `test(todoist): add performance benchmark harness and API count verification` |
| 文書: [TODOIST-PERFORMANCE-PLAN.md](TODOIST-PERFORMANCE-PLAN.md)、完了同期設計の矛盾時の仕様、この引き継ぎ | `docs: record phase 5E performance baseline and contradiction policy` |

push と merge はしていない。

### 検証

Windows、`--locked --offline`。

| 項目 | 結果 |
| --- | --- |
| `cargo fmt --all --check` | 成功 |
| `cargo clippy --all-targets -- -D warnings`（通常版、全機能版） | どちらも警告なし |
| `cargo test` 通常版 | 893 成功、0 失敗、1 ignored（lib 827、bin 40、cli 14、doctest 12） |
| `cargo test --all-features` | 960 成功、0 失敗、1 ignored（lib 861、bin 67、cli 20、doctest 12） |
| `bench_run`（`AM_BENCH=smoke`） | 成功、step の記録 22 件 |
| `bench_run`（空の `AM_BENCH`） | 測定せずに終了 |

ignored は実環境が必要な `windows_moodle_tls::tests::windows_saved_moodle_crl_offline` で、実行していない。Linux と macOS では実行していない。

### ベンチマーク基盤の使い方

`AM_BENCH`（`smoke` か条件の JSON ファイル）を設定した場合だけ測定する。未指定の `cargo test` は件数の検証だけを実行する。

```powershell
$env:AM_BENCH = 'smoke'
$env:AM_BENCH_SAMPLES = '20'
cargo test --release --locked --offline --lib bench_run -- --nocapture --test-threads=1
Remove-Item Env:AM_BENCH, Env:AM_BENCH_SAMPLES
```

結果は `target/am-bench/` に JSON Lines で出る。パラメータ、出力形式、測定上の制約は計画書の §6。

### 5E-2 の開始条件

- 5E-1 の 2 コミットがあり、作業ツリーがクリーンであること。
- 5E-2 の着手の指示があること。
- 条件は計画書 §6.8（通常規模は暖機 1・本測定 20、ストレスは暖機 1・本測定 5、通信遅延なし、release）。条件の JSON は §6.3 の項目で作る。完了意図の事前蓄積は未対応なので、5E-2 の条件に含めない。
- 製品コードの変更、実 API へのアクセスはしない。

## Phase 3E-5E-2 規模別性能測定（2026-11-30、承認済み・コミット済み）

開始時は `feature/notion-sync`、HEAD `c804920`。commit、push はしていない。製品コードは変更していない。

### 経過

1. 最初の試走で、紐付け 1,000 件以上の条件に個別 GET の未到達が出て中断した。
2. 合成サーバーを keep-alive にし、異常な試行を検出して集計から除くようにして本測定した（r1）。API 要求数の結果、keep-alive 対応、異常検出は承認済み。未到達の直接の仕組みは未確定として記録し、追加調査はしない。
3. r1 の大規模条件の時間は合成サーバーの query の負荷が大半だったので、一覧の該当ページだけを複製するようにした。応答と最終状態は改善前とバイト単位で一致。
4. 59 条件を再測定した（r2）。**r2 が最適化前の正式な基準値**（[性能調査と計画](TODOIST-PERFORMANCE-PLAN.md) §6.12、`docs/benchmarks/5e-2/results-r2.csv`）。

### 結果

全 2,931 段階が期待値と一致し、異常 0。要求数などの決定的な値は r1 と一致した。完了 5,000 の dry-run は r1 の 3.7 秒から 0.52 秒になった。サーバーの負荷は 2〜3 割残る。r2 の電源プランは「バランス」（r1 は「究極のパフォーマンス」）。時間を比べるときは条件をそろえる。

### 検証

Windows、`--locked --offline`。`cargo fmt --all --check`、`git diff --check`、両構成の Clippy は成功。`cargo test` は通常版 905 成功（lib 839、bin 40、cli 14、doctest 12）、全機能版 972 成功（lib 873、bin 67、cli 20、doctest 12）、失敗 0、各 1 ignored（`windows_saved_moodle_crl_offline`）。前回からの増加の各 2 件は一覧と外部変更の試験。Linux・macOS は未実行。

### 未コミットの変更

- テストコード: `todoist/tests.rs`、`bench.rs`、`bench/{data,runner,server,expect,server_tests}.rs`
- 文書と条件: この文書、性能調査と計画、`docs/benchmarks/5e-2/`（`README.md`、`normal.json`、`stress.json`、`recheck.json`、`compare.json`、`summarize.py`、`results.csv`、`results-r2.csv`）。`server_tests.rs` の 1 件は条件ファイルを読むので、テストと条件ファイルは同じコミットに含める。

### 最終レビュー（2026-12-01）

指示により r2（`results-r2.csv`）を最適化前の正式な基準値とし、測定基盤の追加の高速化はしない。新規・未追跡ファイルを含む差分を確認した。**問題は見つからず、コードは直していない**（文書だけ追記）。

| 観点 | 結果 |
| --- | --- |
| keep-alive の境界 | `Request::read_from` は同じ `BufReader` で 1 要求ずつ `Content-Length` だけ読む。`chunked` には対応しないが、製品の reqwest クライアントは本文に `Content-Length` を付けるので該当しない（`server_tests` の分割本体・連続要求で確認済み） |
| `Connection: close` | 要求が close なら応答に `Connection: close` を付けて接続を終える。無応答の注入（status 0）も保持後に閉じる |
| `WSAPoll` | 戻り値 0 は待機継続（停止・アイドル上限まで）、正（`POLLHUP`・`POLLERR` を含む）は読み取りへ進み、0 バイトかエラーなら終了、`SOCKET_ERROR`（-1）は終了。`windows-sys` の `Win32_Networking_WinSock` は既存の `cfg(windows)` 依存で、依存の追加はない |
| 非 Windows | `wait_for_request` は常に true で、ブロッキング読み取りと `shutdown`・読み取りタイムアウトに頼る。**macOS・Linux では未実行で、コンパイルも未確認** |
| 終了処理 | `Drop` で停止フラグ → 自己接続で accept を起こす → 各接続を `shutdown` して join。子プロセスは 30 分で打ち切り。自己接続が失敗すると join が戻らない理論上の窓がある（ループバックなので実害は小さい） |
| ページング | 並び順のまま読み飛ばしてページを複製。0 件・割り切れる件数・1 件/ページを試験済み |
| 状態変更後の応答 | キャッシュなし。外部変更が次の要求に現れ、確認済み計画が `PlanChanged` になる試験あり |
| 障害注入 | `failed` キーによる再試行判定、`apply_first`・`after_write` は keep-alive でも同じ動作。障害のある条件は `expect` の対象外（`not_applicable`） |
| 異常試行 | 期待値との不一致・パニックを `anomaly` に記録し、試行ごと集計から除き、最後に失敗させる |
| API 回数 | `expect.rs` が §2 の式で段階ごとに照合。5E-2 の全条件が対象であることを試験で確認 |
| テストビルド限定 | `bench` は `integrated/execution/tests.rs` の `#[path]` 経由で、`apply.rs` の `#[cfg(test)] mod tests` の配下 |
| 秘密情報 | 実 ID・トークン・課題データなし（合成値、ループバックのみ） |

測定記録の保全:

- `results.csv`（r1）と `results-r2.csv`（r2）を保持。生ログから作り直した r2 の CSV はバイト単位で一致、r1 は共通 23 列が全行一致。生ログのハッシュは `docs/benchmarks/5e-2/README.md` の表と一致。
- 生ログをリポジトリ外の `D:/am-bench-archive/5e-2/` に退避した（13 MB、`SHA256SUMS` 付き、既存ファイルなし）。`target/am-bench/` の原本も残している。生ログはコミットしない。
- r1 と r2 の電源プラン・CPU 負荷・空きメモリの違いは README に記録した。測定回数（20／5）と seed（1）は同じ。

文書だけの修正なので全回帰は再実行していない（直前の検証: 通常版 905 成功、全機能版 972 成功、各 1 件 ignored、59 条件 2,931 段階・異常 0）。

### 次の工程

- 5E-3（障害・運用負荷測定）。下記。

## Phase 3E-5E-3 障害・運用負荷測定（2026-12-01）

開始は `1738997`（5E-2 の記録）。**製品コードは変更していない**。実 API、資格情報、`local/`、実 StateStore には触れていない。詳細は [benchmarks/5e-3/README.md](benchmarks/5e-3/README.md)、要約は性能計画 §6.13。

### 結果

- **安全性の問題なし** [実測]: 42 シナリオ（完了 100・1,000 件で 421 段階、通常の回帰 24 件）で、dry-run の書き込み・コミット 0、確認済み計画を超える書き込み 0、二重適用 0。復旧で同じ UUID を再送した 1 件は受領記録で返った。
- **自動同期で進まない状態**: 更新上限の超過（永続停止）、継続する矛盾 1 件（全完了候補が保留）、Capture ごとに変わる失敗（毎周期 `PlanChanged`）、全個別 GET の 429（`RecoveryHeld`）、毎周期のラベル取り消し（他の書き込みを無期限に延期）。
- 一時的な障害（1 回の 503・429・タイムアウト・切断、Notion の 429・529）は読み取り内の再試行か次の周期で自動的に収束した。dry-run だけで失敗した 1 件は、全書き込みを 1 周期遅らせる。
- 書き込みの結果不明は他の課題を 3 周期遅らせる（復旧 → 基準 → 残り）。
- 遅延は「要求数 × 往復時間」で説明でき、往復 100 ms では完了 1,000 件で更新 1 件の周期が約 315 秒になる [仮定を含む]。
- Notion の `public_api_request_blocked` を区別せず 3 回送ることを確認した。

### 検証

Windows 11、rustc 1.97.1、`--locked --offline`、ビルド先 `target/w5-default`・`target/w5-all`。

| 対象 | 通常版 | 全機能版 |
| --- | --- | --- |
| lib | 864成功・1件 ignored | 898成功・1件 ignored |
| bin | 40成功 | 67成功 |
| `tests/cli.rs` | 14成功 | 20成功 |
| doctest | 12成功 | 12成功 |
| 合計 | 930成功・1件 ignored・失敗0 | 997成功・1件 ignored・失敗0 |

5E-2 から両構成 +25（`fault_tests` 24 件と `bench_faults` の入口）。`cargo fmt --all --check`、両構成の Clippy（`--all-targets -- -D warnings`）、`git diff --check` は成功。ignored は `windows_moodle_tls::tests::windows_saved_moodle_crl_offline`。測定は release で遅延 15 条件（約 17 分）と障害 42 シナリオ × 2 規模（約 14 分）。Linux・macOS は未実行。

生ログは `target/am-bench/5e3-{latency,faults}.jsonl` と、写しを `D:/am-bench-archive/5e-3/` に置いた（Git 対象外）。

### 次の工程

- 5E-4（最適化設計）。下記。

## Phase 3E-5E-4 最適化設計（2026-12-01）

この節は 5E-4 の提案時点（`5789841`）の記録である。確定案は下記の 5E-4R を参照する。

開始は `6afc932`（5E-3 の記録）。**製品コードは変更していない**。成果物は [TODOIST-PERFORMANCE-OPTIMIZATION.md](TODOIST-PERFORMANCE-OPTIMIZATION.md)（未承認の提案）。公開の公式 API 文書だけを参照した（Todoist の Sync のタスクのページは 429 で読めず、差分同期の返り方は未確認）。

### 提案の要点

- **最優先: 完了済み紐付けの休止（A3）**。基準・Notion とも完了、一覧になく、未解決意図のない紐付けは個別 GET をやめ、計画に「休止（未観測）」として載せる。状態が動けば観測に戻る。全件確認は利用者が起動する。schema 変更なし、計画ハッシュは v6。完了 1,000 件の変更なし周期の Todoist 要求は 1,003 → 3（理論値）。
- 差分同期（A1）は公式文書の未確認事項のため保留。完了一覧（A2）、永続キャッシュ（A4）、書き込み前の再照合の置き換え（B2）は不採用を提案。
- 障害時の制御: Todoist の 429 で Capture を打ち切る（C1）、`public_api_request_blocked` を再試行しない（C2）、`Retry-After` の出力（C3）。再試行条件の変更なので要レビュー。
- 進行性: ローカル段階を上限から外す（D1）、上限内の分割実行（D2、承認の意味が変わるので利用者の判断）、同じ実行内の再プレビュー（D3、定期実行の側）。矛盾の影響範囲の限定（D4）は保留。
- 実装順: A3 → C1〜C3 → D1 →（承認されれば）D2 →（証拠があれば）D4。

### 利用者の判断事項

設計文書の §10。A3 の採否と全件確認の起動方法・頻度、休止による削除・移動の検出遅れの許容、C1・C2・D1・D2 の採否、定期実行の方針（間隔、変更なし周期の扱い、無人の承認）、差分同期の実環境観測、Ubuntu・macOS の再測定の時期。

### 5E-5 の開始条件

設計文書の §12（提案時点）。利用者のレビューと承認、承認された仕様の文書での確定、クリーンな作業ツリー。**承認まで 5E-5 には着手しない。**

## Phase 3E-5E-4R 最適化設計の確定（2026-12-01、承認済み）

開始は `5789841`。成果物は [TODOIST-PERFORMANCE-OPTIMIZATION.md](TODOIST-PERFORMANCE-OPTIMIZATION.md) の確定案。

- 第 1 版: 利用者は 5E-2・5E-3 の完了を承認し、5E-4 の提案への方針を示した。それに沿って確定案に改訂した。
- 第 2 版: 最終設計レビューで方向性は承認され、残った指摘を解消した。

製品コードは変更していない。実 API、資格情報、`local/`、実 StateStore には触れていない。承認後に文書だけをコミットした（`docs: finalize phase 5E performance optimization design`）。

### 第 2 版の要点

- **完了同期と休止の両立（設計 §3.2〜§3.8）**
  - **休止は、Capture 全体で G1〜G4 がすべて成り立つときだけ有効にする**。
    - G1: 観測方式が通常
    - G2: 未解決の意図がない
    - G3: 書き込み方向が有効な完了候補がない
    - G4: 同じ apply の中で、先の Capture が休止を無効にしていない
  - 候補は、個別 GET の前の情報だけで判定する（`may_complete`）。
    - 根拠: `compare` は Notion の確定した状態を要求し、Notion の観測はスナップショットだけから決まる。Todoist の完了は個別 GET からしか作られず、その GET は一覧にない場合か行に印がある場合にだけ送られる。統合の経路では、履歴と移動の記録は常に空である。
    - `compare` の候補 ⊆ `may_complete` であることを、網羅試験で確かめる。
  - 子・祖先・`detail_conflict` を使うのは、完了の送信（`structure_hold`）と再送（`readback.children`）だけで、基準の一致（`agree_completion`）は使わない。そのため、これらが意味を持つ Capture では休止が必ず無効になり、保護範囲は v5 と同じになる。
  - 第 1 版の「送信直前の再取得で補う」という説明は撤回し、§8 との不整合を解消した。
  - 1 回の apply の中では、一度無効になった休止を有効に戻さない。自分の完了の確定で休止の集合が変わり、`verify_remaining` が `PlanChanged` を出すのを防ぐためである。
- **API 回数モデル（設計 §3.9・§12）**
  - 変更のない周期と、メタデータだけの周期は、K に依存しなくなる（K = 1,000 で 1,003 → 3、更新 1 件で 3,011 → 11）。
  - 完了の操作を含む周期は減らない。第 1 版の「混在 6 件で 9,089 → 89」は誤りだったので取り消した。
  - 1 日の効果は、候補が残る時間 d で決まる（d = 0 で −99.4%、d = 48 で −82.7%）。
  - 5E-2 の 59 条件を分類した。削減あり 29、候補で無効 8、方向の扱いで変わる 1、K_d = 0 が 21。
  - 5E-3 の 42 シナリオを障害の注入先で分類した。休止の対象 16、候補 3、共有 9、書き込み・復旧 4、ローカル・上限 9、全 GET 1。
  - 休止で読まれなくなる障害には、二重の試験（影響を受けなくなったことの試験と、通常観測での障害処理を維持する試験）を用意する。到達数が 0 の試験は、合格に数えない。
- **全件確認（設計 §4）**
  - `--full-observation` は、独立した読み取り専用の操作とする。承認用のハッシュは出さず、結果も保存しない。
  - 全紐付けを 11 区分に分類し、優先順位を付ける。404 は削除と断定しない。
  - 件数の関係式を定めた。不完全なら終了コード 2、異常があれば 6、どちらもなければ 0 とする。
  - 予算は、クライアントの送信点で試行ごとに数える。再試行も含めて、予算と間隔の門を通す。
  - 設定と既定値:
    - `todoist_interval_ms`: 200（暫定。公式の保証はない）
    - `max_todoist_requests`: 10,000
    - `max_notion_requests`: 1,000
    - `deadline_seconds`: 3,600
  - 予算の判定: 一覧の取得の後に予定数を確定する。事前に予算が足りなければ停止し、実行中に尽きたら残りを `not_read` にする。
- **承認（設計 §5）**
  - 計画ハッシュは v6、通常承認は v4 にする。復旧承認は v2、schema は v2 のままにする。5E-5C では計画ハッシュ v7、通常承認 v5 を予定する。
  - `POLICY_VERSION` は、承認の文脈・出力・ハッシュだけで使われ、意図には保存されない。
  - 旧版の承認を消すロールバックの手順を定めた。
- **上限（設計 §7）**
  - `--accept-exceeded-limits` は導入しない。
  - 処理予算は既定で無効。選択の順序は、操作の順序、同じ種類の中ではページ ID の昇順とする。
  - 5E-5C の試験の記述を修正した。ローカルの取り消しが上限を超えたら停止する。ローカルが上限内でリモートの候補だけが上限を超える場合は、ローカルの処理を進める。

### 確定した判断（設計 §13.1）

1. G3 は有効な書き込み方向で絞る。
2. 残り続ける完了候補は、原因の表示だけにする。除外や階層の保護の緩和はしない。
3. 旧版の承認の残りは運用の手順で防ぐ。承認ファイルの自動削除は加えない。
4. 全件確認の既定値と範囲は第 2 版の提案どおり。

未確定の事項は設計 §13.2（5E-5B 以降）。

### 検証

文書だけの変更なので、全回帰は再実行していない（直前の検証は 5E-3 の節の件数）。`git diff --check` は成功。

### 5E-5A の開始条件

設計 §15。第 2 版の承認と判断の確定で満たした。

## Phase 3E-5E-5A 休止と全件確認（2026-12-01、承認済み）

開始は `5789841`。承認された第 2 版を文書だけの `b22d4f0`（`docs: finalize phase 5E performance optimization design`）で確定した後に実装した。コミットは `feat(todoist): add dormant observation and bounded full observation` と `docs: record phase 5E-5A implementation and verification`。実 API、資格情報、`local/`、実 StateStore には触れていない。StateStore の schema は v2 のまま。依存関係は追加していない。

### 実装

- 休止（設計 §3）: `integrated/dormancy.rs`、`may_complete`（`completion/plan.rs`）、`Dormant` の各型、`execution.rs` の実行内固定。
- 版: 計画ハッシュ v6、通常承認 v4。復旧承認 v2 は維持。v5 のハッシュは `plan_hash_version_unsupported`（終了コード 2）。
- 全件確認（設計 §4）: `--full-observation`、`execution/full_observation.rs`、`request_gate.rs`。
- 使い方と移行・ロールバックの手順: [TODOIST-SYNC-CLI.md](TODOIST-SYNC-CLI.md)。設計との差は[設計 §16](TODOIST-PERFORMANCE-OPTIMIZATION.md#16-5e-5a-の実装記録2026-12-01承認済み)。
- 要求数と障害到達: [benchmarks/5e-5a/README.md](benchmarks/5e-5a/README.md)。

### 仕様の変更で期待値を変えた既存の試験

| 試験 | 変更 | 理由 |
| --- | --- | --- |
| `cli/todoist/tests.rs`、`label_ownership_tests.rs`、`tests/cli.rs` | 仮の現行ハッシュを v5 → v6。v5 の拒否を追加 | 版の更新 |
| `loopback/counts.rs` | 両側完了の紐付けの周期が (4, 4) → (4, 3) | 休止 |
| `bench/expect.rs` | 要求数と件数の式に休止を追加 | 休止 |
| `bench/model_tests.rs` | 完了済みを読まない式に変更し、通常観測の式を別に固定。流量制限・タイムアウトは恒久保留を加えて観測を維持 | 休止で注入先が読まれなくなる |
| `bench/server_tests.rs` | 接続の再利用と欠落要求の検出は、保留の完了候補を置いて観測を維持（接続は Writer を含め 3） | 同上 |
| `bench/fault_tests.rs` | 16 シナリオを恒久保留つきで実行し、保留数に 1 件加える。到達の確認と休止側の試験を追加 | 同上 |

安全性の期待値（書き込み数、二重適用、DB 不変、保留の理由）は弱めていない。

### 検証（Windows 11、`--locked --offline`）

| 対象 | 通常版 | 全機能版 |
| --- | --- | --- |
| lib | 909 成功・1 ignored | 943 成功・1 ignored |
| bin | 42 | 72 |
| `tests/cli.rs` | 14 | 20 |
| その他の統合試験と doctest | 6 + 6 | 6 + 6 |
| 合計 | 977 成功・1 ignored・失敗 0 | 1,047 成功・1 ignored・失敗 0 |

`cargo fmt --all --check`、両構成の Clippy（`--all-targets -- -D warnings`）、`git diff --check` は成功。最初の通しの回帰では `tests/cli.rs` の 2 件が両構成で失敗した（仮の現行ハッシュに v5 を使っていたため）。直して取り直した値（970・1,039）で実装を報告した。上の表は、最終レビューの修正と追加の試験の後に取り直した値である。

### 最終レビュー

直した点:

- `src/cli/mod.rs`: `--full-observation` が macOS の recurring の使い方にも混入していた。削除した。
- 全件確認: 祖先の読み取りに応答がない・送れない紐付けが `held` になり、`complete: true` になり得た。`read_failed`・`not_read` にした。
- 全件確認: `retry_after_seconds` に、再試行で解消した値や Notion の値が混ざり得た。`todoist_rate_limited` のときの Todoist の値だけにした。
- `observe_full` が範囲外の設定を受け付けた（CLI は検証済み）。拒否する。
- `compare_counts.py` が基準値だけにある段階を無視した。失敗にする。

追加した試験: 両方向の完了意図が、復旧の範囲だけの承認で、UUID・操作・承認・事前の観測を変えずに復旧すること。期限が少しずつ届く応答本文も打ち切ること。全件確認の上限が通常の同期に影響しないこと。共通の読み取りの失敗。

完了意図の復旧互換性の根拠: 完了の承認ハッシュ（`todoist_apply.rs`・`notion_apply.rs` の `approval`）は、統合ポリシーの版と計画ハッシュの版を含まない。これらのファイルと StateStore は `b22d4f0` から変更していない。保存列はスキーマのトリガーで不変である。旧版のバイナリが作った DB を新版で読む試験はしていない。

要求数の記録の「146 段階」と実行ログの「166 段階」の差は、リモート要求のない `status` 20 段階を比較から除いたためで、段階は減っていない。

### 未検証と残るリスク

- 実 API での確認（長期間たった完了タスクの GET、全件確認の各区分、実際の 429 と `Retry-After`）。200 ms の間隔は公式の保証がない。
- macOS・Linux。時間の測定と反復測定（5E-5E）。障害シナリオの完了済み 1,000 件。
- 全件確認のセクションの読み取りは、合成サーバーにセクションがないので、門を通ることをクライアント単体で確認した。セクションの 5xx は `held` になる。
- 元の条件の `get-recovers` は 2 周期目から休止になり、回復の処理に到達しない（恒久保留つきの試験で確認）。
- 効果は完了の候補が残る時間に依存する。恒久的な保留があると削減はない。
- `may_complete` は `compare`・`DetailReason`・`observe_todoist` に依存する。変更時は網羅試験で確かめる。
- ロールバックで通常の許可の解除を省くと、旧版で古い許可が再び有効になる。

### 5E-5B への引き継ぎ（5E-5B で実施）

1. Todoist の個別 GET と祖先の GET の 429 で、通常の Capture を打ち切る。
2. Notion の `public_api_request_blocked` を再試行しない。
3. `Retry-After` を上位の層へ伝える。
4. 全件確認の共通の読み取りが失敗した場合にも `Retry-After` を出力する。
5. 書き込みの前、書き込みの後、復旧中の流量制限を区別する。
6. 冪等性と未解決の意図の維持（UUID と元のペイロード、再送期限）を変えない。

5E-5E へ引き継ぐ測定: 障害シナリオの完了済み 1,000 件、時間の反復測定、Ubuntu・macOS。

## Phase 3E-5E-5B 流量制限と遮断（2026-12-01、承認済み）

`d1a7446` の上で実装した。コミットは `feat(todoist): stop rate-limited captures and propagate retry information` と `docs: record phase 5E-5B rate limit handling and verification`。実 API、資格情報、`local/`、実 StateStore には触れていない。

- 内容と設計との差: [設計 §17](TODOIST-PERFORMANCE-OPTIMIZATION.md)。出力と終了コード: [CLI の文書](TODOIST-SYNC-CLI.md#流量制限と遮断)。要求数: [記録](benchmarks/5e-5b/README.md)。
- 版（計画ハッシュ v6、通常承認 v4、復旧承認 v2、schema v2）と再試行の回数・待ち時間は変えていない。依存の追加もない。

### 検証（Windows 11、rustc 1.97.1、`--locked --offline`、既定の並列）

| 対象 | 通常版 | 全機能版 |
| --- | --- | --- |
| lib | 936 成功・1 ignored | 971 成功・1 ignored |
| bin | 42 | 77 |
| `tests/cli.rs` | 14 | 20 |
| その他と doctest | 6・6 | 6・6 |
| 合計 | 1,004 成功・1 ignored・失敗 0 | 1,080 成功・1 ignored・失敗 0 |

直前の基準（977・1,047）との差は追加した試験の分である。`cargo fmt --all --check`、両構成の Clippy（`-D warnings`）、`git diff --check` は成功した。

旧挙動を期待していた 7 件の試験は、期待値と名前を新しい挙動に合わせた（[変更前後の式](benchmarks/5e-5b/README.md#8-回帰の期待値の変更)）。読み戻しの失敗から復旧を待つ経路は、書き込みの後だけを制限する試験に移した。予算の門の単体試験にあった待ち時間の記録の確認は、`RateLimitRecord` の試験に移した。

### 承認された判断

1. 429 が残る間は Capture 全体を打ち切る。その周期は無関係な課題も同期しない。
2. Todoist 同期の完了の書き込みが遮断された場合は結果不明にする。未適用だった意図は自動では解消せず、手動の確認が要る。
3. 確認中の 429 は `blocked`（2）。復旧の確認の Notion の 429 も打ち切る。
4. 解消しなかった制限だけを出力し、両サービスは `rate_limits` で区別する。
5. 全件確認のセクションの 5xx は `read_failed`。
6. **LMS 同期は現行の仕様を維持する。** 遮断も他の 429 と同じく作成意図を解除し、次の実行は同期キー（course setup はグループ ID とルールのキー）の照合の後にだけ作成する。

### 最終レビュー

- LMS の作成意図が遮断で `unknown` に残る実装だった。現行の仕様に戻し、完了の書き込みだけを結果不明にした。
- 遮断の応答に `Retry-After` があると後続の要求が待っていた。待たずに失敗させる。
- 理由の本文が細切れに届くと、要求の timeout を超えて読み続けた（3 回で約 6 秒、timeout 500ms）。総時間の上限を加えた。
- 追加した試験: LMS の初回同期の経路と定期実行・course setup で、遮断された作成が未適用でも適用済みでも重複しないこと、更新の遮断、本文の 16KiB の境界と期限、送信後の復旧、CLI の読み戻しと復旧の出力。

### 残存課題

- **LMS の `unknown` の作成予約を手動で解消する手段がない**（今回の対象外）。timeout・5xx などで残り、Notion に該当ページがないと、その取得元の定期同期が `reconciliation_required` で止まる。
- 重複の防止は、作成直前と次回の照合で適用済みのページが読めることに依る。Notion の検索への反映が遅れる、ページが移動・ゴミ箱に入った場合は合成試験で確かめられない。これは通常の 429 の以前からの扱いと同じである。
- 遮断が未適用であるという公式の根拠はない。
- 実際の 429・遮断の本文と `Retry-After`、時間の反復測定、Ubuntu・macOS。macOS 専用の分岐（`cli/mod.rs` の診断、`notion/client.rs` の検証用書き込み）は Windows ではコンパイルしていない。`tests/test_recurring_runner.py` は Windows では実行できない。
- 5E-5E へ: 祖先・セクション・書き込み前後の障害の、完了済み 100・1,000 件での測定。

### 次の工程

5E-5C（`local_state`・安全上限・処理予算、計画ハッシュ v7、通常承認 v5）は指示を受けてから始める（実施済み、下記）。

## Phase 3E-5E-5C ローカル段階・安全上限・処理予算（2026-12-02、承認済み）

`2326309` の上で実装した。コミットは `feat(todoist): separate safety limits and add per-apply processing budgets` と `docs: record phase 5E-5C processing budgets and verification`。実 API、資格情報、`local/`、実 StateStore には触れていない。StateStore の schema は v2 のまま。依存関係は追加していない。

### 実装

- ローカル段階: 所有ラベルの取り消しの件数だけを `limits.update` で判定する（`ExceededRevocationLimit`、出力 `revocation_limit_error`）。基準の初期化・更新は数えない。新規書き込みの候補の超過は出力とハッシュに残すが、ローカル段階を止めない。`IntegratedPreview::within_limits` が段階ごとに判定する。
- 処理予算: `integrated/budget.rs`。設定 `budget: { create, update, to_todoist, to_notion }`（既定は無効、値は 1〜その種類の安全上限）。新規書き込みの段階で、安全上限を全候補で判定した後に、種類ごとにページ ID の昇順で選ぶ。残りは `IntegratedAction::Deferred`（範囲なし、実行なし、状態 `deferred`）。
- 複数書き込み中: 最初の確認の選択を `RunLatch` に固定し、以後の確認は選ばれたページだけを候補にする（補充しない）。外部の変更は `verify_remaining` で停止する。
- 版: 計画ハッシュ v7（v5・v6 は通信前に `plan_hash_version_unsupported`）。通常承認 v5。予算は計画ハッシュと通常承認の内容に入る。復旧承認の内容は以前とバイト単位で同じ（v2 の許可は `current` のまま）。
- 使い方・既定値・範囲・移行・ロールバック: [CLI の文書](TODOIST-SYNC-CLI.md#安全上限と処理予算)。設計との差: [設計 §18](TODOIST-PERFORMANCE-OPTIMIZATION.md)。周期ごとの比較: [記録](benchmarks/5e-5c/README.md)。

### 仕様の変更で期待値を変えた既存の試験

| 試験 | 変更 | 理由 |
| --- | --- | --- |
| `bench/model_tests.rs` の `exceeded_update_limit_also_blocks_the_label_revocation` | 取り消しが進み、次の新規書き込みが `Limits` で止まる試験に置き換えた（名前も変更） | ローカル段階の上限の分離（設計 §7.2） |
| `bench/fault_tests.rs` の `an_exceeded_limit_stops_everything_in_every_cycle` | `revocation-and-update-limit` を対象から外し、`budget_tests.rs` で新しい挙動を確かめる | 同上 |
| `cli/todoist/tests.rs`、`label_ownership_tests.rs`、`tests/cli.rs` | 仮の現行ハッシュを v6 → v7。v5 と v6 の拒否 | 版の更新 |

安全性の期待値（書き込み数、二重適用、DB 不変、保留の理由）は弱めていない。新規の試験は `bench/budget_tests.rs`（23 件）、CLI の承認・設定・移行の試験（通常版 2 件、全機能版はループバックを含め 3 件）。合成サーバーに「次の書き込みの直後に遠隔の状態を変える」機能（`Server::edit_after_next_write`）を加え、適用の途中の外部変更を決定的に起こせるようにした。

### 承認された設計との差（最終レビューで確認）

予算 0 と安全上限を超える値は設定の誤り、省略・`null` は予算なし。安全上限を超えた計画には延期を付けない。適用中の選択の固定。隔離中のローカル段階の再確認もローカルの上限で行う。延期が残る適用は `repreview_required`。既存の保護と承認の意味は変えていない（下の最終レビュー）。

予算を無効に戻した場合: 承認の内容は設定（予算を含む）から計算するので、予算を設定した状態の許可は `stale` になる。以前に**同じ v5 で予算なしの設定**のまま許可した範囲が解除されずに残っていれば、それは再び `current` になる（上限などほかの設定項目を戻した場合と同じ挙動で、その設定を承認した記録である）。v3・v4 の許可は版が違うので、予算を戻しても `current` にならない。

### 検証（Windows 11、rustc 1.97.1、`--locked --offline`、既定の並列）

| 対象 | 通常版 | 全機能版 |
| --- | --- | --- |
| lib | 959 成功・1 ignored | 994 成功・1 ignored |
| bin | 44 | 80 |
| `tests/cli.rs` | 14 | 20 |
| その他と doctest | 6・6 | 6・6 |
| 合計 | 1,029 成功・1 ignored・失敗 0 | 1,106 成功・1 ignored・失敗 0 |

直前の基準（1,004・1,080）との差は追加した試験の分（lib 23、bin 通常版 2・全機能版 3）。最終レビューの試験を加えた最終の形で、通常版 1 回・全機能版 3 回続けて失敗 0（全回帰と負荷の大きい測定は並行させていない）。`cargo fmt --all --check`、両構成の Clippy（`--all-targets -- -D warnings`）、`git diff --check` は成功。5E-3 の 42 シナリオと予算の 9 シナリオを完了済み 100 件で測った（[記録](benchmarks/5e-5c/README.md)）。

不安定な失敗の経緯は下の「回帰の負荷と不安定な失敗」。

### 最終レビュー（2026-12-02）

- ローカル段階: リモートの候補だけが上限を超える場合に実行し、取り消しの件数が上限を超えれば基準を含めて止まる。基準の初期化・更新は数えない。`metadata` の承認とハッシュの照合、リモートの書き込み 0、`repreview_required`、取り消しと付け直しの分離、隔離中の再確認（隔離・保護範囲・アクティブ一覧・残りの行・残りの取り消しの一致）は維持。
- 予算と `RunLatch`: 安全上限とプロジェクトの容量は、計画の作成と `recount_limits` で全候補に対して数え、`defer` は数え直さない。適用の途中の確認でも `verify_remaining` が全候補の安全上限（`plan.within_limits()`）を確認する。固定した選択の外の候補はすべて延期になり、選択済みにも補充にもならない。延期の行は範囲を持たず（`write_scope`・`approval_scope` が `None`）、`updates_baseline` も偽で、ラベルの取り消しは段階を決める前に計算する。予算のある種類は候補があれば 1 件以上選ぶので、必要な範囲が延期で省かれることはない。
- 追加した試験: `outside_changes_between_budgeted_writes_stop_the_apply`（選択済み・延期・追加・削除・**全候補の上限超過**の 5 通り。どれも書き込み 1 件の後に `PlanChanged`、延期した候補は未実行、意図 0。上限超過の場合は次の計画が `Limits`）、`outside_excess_stops_an_unbudgeted_apply_alike`、`budgets_and_dormancy_combine_without_changing_either`（休止の行と個別 GET、延期した完了候補で休止が無効のまま）。
- 測定の照合: `budget-semester-start` の「25 → 20 → 20」は、周期 0 が作成 20 と予算のない基本の 5 件（更新 2・完了 3）の合計で、作成は各周期 20 件。作成したタスクは 60 件（[記録](benchmarks/5e-5c/README.md)）。41 シナリオの一致は比較スクリプトが判定し、残る `revocation-and-update-limit` の変化（周期 0 のローカル段階の実行）は §7.2 のとおり。

### 回帰の負荷と不安定な失敗（事実と推定）

確かめた事実:

- `budget_tests` の最初の形（完了済み 6 件、作成 60 の周期を含む 20 件が並列）で、全機能版の lib の全回帰が 5 回中 4 回、変更していないループバック試験 1〜2 件で失敗した（毎回違う試験。`webclass_auth`・`moodle_http`・`notion_apply`・`write_probe`・`course_setup`・`recovery_review` など、短い timeout や受け付けの期限を持つもの）。
- 失敗した試験は単独では成功した。`--skip budget_tests` では 2 回とも成功した。`HEAD` の書き出したツリーでは 3 回ともこの種の失敗はなかった（下の 2 件を除く）。
- 規模を縮めて 1 件ずつ実行する形にした後、全機能版の全回帰は 3 回続けて失敗 0（最終の形でも取り直した。下の検証）。

推定: 新しい試験の合成サーバーと Capture の負荷で、ほかの試験の短い期限が間に合わなくなった。CPU と接続の負荷のどちらが主因かは確かめていない。

未解明: `HEAD` を `git archive` で書き出したツリーの全機能版 lib では、`moodle::tests::malformed_calendar_or_event_fails_whole_parse` と `moodle_http::tests::sync_tests::sync_fetch_parse_and_validation_failures_leave_database_unchanged` が 3 回とも失敗した。作業ツリーでは毎回成功する。原因は調べていない。5E-5C の製品変更が原因である証拠はなく、修正はしていない。

### 未検証と残るリスク

- 毎周期のラベルの取り消しによる延期は残る（`revocation-every-cycle` は変更前と同じ 5 周期）。同一実行の再プレビューと無人の承認は Phase 4。
- 予算は 1 回の適用の件数だけを制限する。周期をまたぐ累積の制限はない。予算で周期が増えるぶん要求は増える。
- 完了済み 1,000 件での進行性の測定、時間の測定、Ubuntu・macOS。
- 既存のループバック試験の期限は、並列の負荷が増えると不安定になる（上記）。試験を追加するときは負荷に注意する。
- 旧版のバイナリが作った承認ファイルと DB を新版で読む試験は、承認の内容を以前の式で計算して比べる単体試験と、v3・v4 の許可を書き込んだ CLI 試験で代えた。旧版の実バイナリは使っていない。

### 5E-5D への引き継ぎ

観測の矛盾の原因（タスク ID と種類）の表示だけを改善する。`detail_conflict` の保護範囲と判定は変えない。

### 5E-5E への追加の引き継ぎ

- 5E-5B の最終レビューで、Notion の遮断の理由の本文が細切れに届くと、要求の timeout だけでは総時間を制限できないことが分かった（遮断の本文には総時間の上限を加えた）。**5E-5A の全件確認で、通常の成功応答の本文が細切れに届く場合にも実行期限（`deadline_seconds`）を超えないか**を別途確かめる必要がある。5E-5C は HTTP の本文の読み取りを変えていないので、今回は実装していない。
- 障害シナリオの完了済み 1,000 件での測定、性能（時間）の反復測定、大規模な処理予算の測定、macOS・Ubuntu での検証。
- 回帰試験の負荷による不安定性（上記）。

Phase 4 以降: 周期をまたぐ累積の書き込み上限、継続的なローカル段階による延期、無人の承認と同一実行での再プレビュー。

### 次の工程

5E-5D は下記のとおり実装済み。5E-5E は指示を受けてから始める。

## Phase 3E-5E-5D 観測の矛盾の原因の表示（2026-12-02、実装済み・レビュー待ち）

`8d0a1da` の上の作業ツリー（未コミット）。実 API、資格情報、`local/`、実 StateStore には触れていない。依存関係は追加していない。診断情報だけの追加で、判定と安全性は変えていない。

### 実装

- `detail_conflict`（Capture 全体の矛盾）を立てる条件は `ActiveHierarchy::contradicts_active` の 1 か所。その中身を `contradiction()`（原因 `DetailConflictKind` を返す）に移し、`contradicts_active` は `.is_some()` にした。判定の一覧は [設計 §19](TODOIST-PERFORMANCE-OPTIMIZATION.md)。
- `--dry-run` と適用結果の JSON に `detail_conflicts: [{task_id, kind}]`。順序はタスク ID 昇順で、1 タスク 1 件。適用では、途中の再確認を含むすべての確認の矛盾を重複なしでまとめる。仕様と例は [CLI の文書](TODOIST-SYNC-CLI.md#観測の矛盾の原因detail_conflicts)。
- 集約の仕様（重複排除の単位 `(task_id, kind)`、順序、CLI の事前の確認は含まない、途中の失敗では失敗前の確認の分だけ）は [CLI の文書](TODOIST-SYNC-CLI.md#観測の矛盾の原因detail_conflicts) と設計 §19。
- 計画ハッシュの入力のタプルに入れていない。v7・通常承認 v5・復旧承認 v2・schema v2 は変えていない。追加の要求はない。

### 試験

新規 9 件（lib 8、bin 1）。既存の矛盾関連試験の期待値は変えていない。

- `hierarchy.rs`: 全条件の `kind`、旧式の判定との一致（`contradicts_active` が変更前の式と全ケースで同じ）、`kind` の名前。
- `contradiction_tests.rs`: 4 種類の矛盾の `kind`（プレビューと適用、要求数 8・8、書き込み 0、DB 不変）、適用の途中の再確認の矛盾の報告（`PlanChanged`）、矛盾なし・解消後は空、順序と重複なし、直列化。
- 最終レビューで追加: `several_contradictions_in_one_capture_are_ordered_and_hold_every_completion`（同一 Capture で 2 タスクが矛盾、`TaskA`→`TaskB` の順。もう一方が矛盾しない場合は矛盾したタスクだけを名指しし、残りの完了候補も構造の観測で保留）。要求数は台本どおり（余分な要求は合成サーバーが拒否）、書き込み 0、DB 不変、診断にタイトルを含まない。
- `cli/todoist/tests.rs`: 適用出力の `detail_conflicts` が、状態・終了コードなどを変えないこと。
- 5E-3 の矛盾 3 シナリオ（`contradiction-once`・`-persistent`・`-completed`）の試験は変更なしで成功。

### 検証（Windows 11、rustc 1.97.1、`--locked --offline`、既定の並列）

| 対象 | 通常版 | 全機能版 |
| --- | --- | --- |
| lib | 967 成功・1 ignored | 1,002 成功・1 ignored |
| bin | 45 | 81 |
| `tests/cli.rs` | 14 | 20 |
| その他と doctest | 6・6 | 6・6 |
| 合計 | 1,038 成功・1 ignored・失敗 0 | 1,115 成功・1 ignored・失敗 0 |

直前の基準（1,029・1,106）との差は追加した 9 件。最終レビューで統合試験を 1 件加えた後、両構成の全回帰を各 1 回再実行した。`cargo fmt --all --check`、両構成の Clippy、`git diff --check` は成功。

### 未検証と残るリスク

- 計画ハッシュは実行ごとに変わる値（DB のパスと更新時刻）を含むので、変更の前後で値そのものは比べていない。ハッシュの入力に入っていないことをコードで確認した。
- 複数の確認にわたる集約（同じタスクで種類が違う矛盾、確認が途中で 429 で失敗する場合）は、集約の集合の単体試験とコードの確認で代えた。1 回の適用で複数の確認が別々の矛盾を見つける実走の試験は作っていない。
- 全件確認の出力には `kind` を加えていない。
- 5E-5E へ引き継ぐ事項は変更なし（上の「5E-5E への追加の引き継ぎ」）。

## Phase 3E-5E-5E-1・5E-5E-2 最終安全性検証・Windows 性能再測定（2026-12-02、実施済み・Windows の性能測定は承認済み）

`89f7515` の上の作業ツリー（未コミット）。**製品コードは変更していない**。追加・変更はテストコード（`bench/deadline_tests.rs` 新規、`bench/server.rs`、`bench/faults.rs`、`bench/fault_tests.rs`、`bench.rs`）と、[`docs/benchmarks/5e-5e/`](benchmarks/5e-5e/windows/README.md) の記録だけ。実 API、資格情報、`local/`、実 StateStore には触れていない。

### 結果の要点（詳細は [記録](benchmarks/5e-5e/windows/README.md)）

- **5E-5E-1 実行期限**: Notion・Todoist の全読み取り 10 経路 × 6 形（無応答、ヘッダー遅延、成功本文・エラー本文（429・503）の分割送信、本文途中の切断）の 60 ケースと、Retry-After・送信間隔・予算と期限の競合 4 ケースで、**期限を超えて HTTP 処理が続くことはなく**（最長 1.22 秒。早く終わるケースもある。クライアント timeout は 30 秒）、期限の後に新しい要求は届かず、書き込み 0・DB 不変、不完全な確認は成功扱いにならなかった。5E-5B の最終レビューの懸念は成功応答でも起きていない。問題なし。観察: Notion の成功本文が期限で切れるとエラーの種類が `Timeout` でなく `Transport` になる（総時間への影響なし）。
- **5E-5E-2 性能**: 59 条件で Notion の要求・書き込み・コミット・最終 DB は r2 と同じ、Todoist の要求は 110,086 → 17,095、増加 0。完了済み 1,000 件の dry-run は p50 106 → 57 ms。要求数が変わらない段階の時間は r2 の 1.08 倍だが、同日の変更前の製品も 1.10 倍で、変更前後の差は 1.02 倍（環境差）。最初の通常規模の測定（run A）は私の作業との重なりで外れ値が出たため、取り直した run B を正式な値にした（run A は記録に残した）。
- **障害**: 59 シナリオ（既存 42、5E-5C の予算 9、追加 8）を完了済み 100・1,000 件で、`base`（5E-3 と同じ条件）と `observed`（全周期で完了済みを観測する）の 2 条件で測定（各 678 段階）。安全性の問題 0。休止の効果、5E-5B の 429 の打ち切り、5E-5C のローカル段階の分離を区別して記録した。`todoist-429-all-gets` の 1,000 件を実測（シナリオ全周期の合計 9,119 要求。旧は導出の 30,000。429 の 2 周期は計 12 要求で、残りは回復後の通常の同期）。
- **進行性の変化（意図）**: 祖先・セクション・個別の 429 が続くと読み取り全体が `blocked`（`ancestor-429`・`section-429`・`todoist-429-get-none` は書き込み 0 のまま 6 周期）。5xx は紐付け単位の保留で他は進む。
- **遅延**: 休止の周期は往復 100 ms で dry-run 10.96 → 0.92 秒（完了済み 100）。完了の候補・未解決の意図・恒久的な保留がある周期は休止が無効で従来と同じ。完了済み 1,000 件・50 ms の休止なし dry-run は実測 51.6 秒。往復 300 ms の休止なしは約 300 秒で 5 分間隔を超える [導出]。
- **処理予算**: 予算は 1 回の処理量を制限する。1,000 件で作成 60 の最大 apply は 70,788 → 28,008 要求、10.4 → 4.0 秒。総要求数は作業の内容で増えも減りもする（`complete-6` は 13,239 → 17,275、`semester-start` は 70,703 → 29,201）。予算超過 0、二重適用 0。

### 検証（Windows 11、rustc 1.97.1、`--locked --offline`、既定の並列）

| 対象 | 通常版 | 全機能版 |
| --- | --- | --- |
| lib | 979 成功・1 ignored | 1,014 成功・1 ignored |
| bin | 45 | 81 |
| `tests/cli.rs` | 14 | 20 |
| その他と doctest | 6・6 | 6・6 |
| 合計 | **1,050 成功・1 ignored・失敗 0** | **1,127 成功・1 ignored・失敗 0**（3 回続けて） |

直前の基準（1,038・1,115）との差は追加した 12 件（`deadline_tests` 6、`fault_tests` 6）。全回帰の後に `cargo fmt --all` で 2 か所の整形だけを直した（意味の変更なし）。`cargo fmt --all --check`、両構成の Clippy（`--all-targets -- -D warnings`）、`git diff --check` は成功。全回帰と大規模測定は並行させていない。不安定な失敗は今回なし。

### 未検証と残るリスク

- 往復 100・300 ms の完了済み 1,000・5,000 件の時間（導出のみ）、完了済み 5,000 件の障害シナリオ、旧実装の大規模条件の再測定、Notion の 350 ms の間隔を含む時間、実 API の応答時間。
- 残るボトルネック: 休止が無効な周期の O(K)（apply は O(W×K)）、Notion の query（5,000 件で 55 要求）、429 の長期化で全体が止まること、毎周期のラベル取り消しによる延期。
- macOS・Ubuntu の検証は未実施。手順は [引き継ぎ](benchmarks/5e-5e/NEXT-PLATFORMS.md)。

### 次の工程

利用者のレビューを待つ。承認後、macOS・Ubuntu の検証（指示を受けてから）。5E-6 は着手しない。

## Phase 3E-5E-5E-3 macOS クロスプラットフォーム検証（2026-12-02、実施済み・レビュー待ち）

HEAD `6f9fc8b`（ブランチ `feature/notion-sync`）の上、macOS 26.6.2（Apple M2、16 GiB、バッテリー駆動、Rust 1.97.1）で実施。**製品コードの変更なし**。実 API・資格情報・Keychain・`local/`・実 StateStore・実 LaunchAgent には触れていない。詳細は [記録](benchmarks/5e-5e/macos/README.md)。未コミット。

### 結果の要点

- **全回帰**: 通常版 1,058 成功・4 ignored、全機能版 1,129 成功・4 ignored（3 回とも同じ）、失敗 0。fmt・両構成の Clippy・`git diff --check` 成功。件数の差（Windows は 1,050・1,127）は OS 別の `cfg`（macOS 専用の `tests/cli.rs` と `verification_live`）。1 件単位の照合は未実施。
- **測定基盤の問題を 1 件修正**: 非 Windows の合成サーバーで、クライアントが閉じた接続への `set_read_timeout` が macOS で `EINVAL` になり、サーバーのスレッドが panic した（`src/todoist_sync/integrated/execution/bench/server.rs`）。閉じた接続として扱う形に変更（期待値・timeout は不変）。修正後に両構成の全回帰と静的検査をやり直して失敗 0。
- **要求数は Windows と完全一致**: 通常規模 48 条件・129 段階で差 0。障害 59 シナリオ × `base`・`observed`（完了 100）の 118 行、処理予算 13 シナリオ（48 周期）も一致。
- **期限**: 60 ケースの最長 1.208 秒（Windows 1.22 秒）。リモートの変更要求 0、DB 不変。
- **同一機器の変更前後**（`b22d4f0` → `6f9fc8b`、交互に 2 往復）: Todoist 要求が減る条件の p50 は 0.52 倍（中央値）、変わらない条件は 1.01〜1.02 倍。
- **排他・子プロセス・強制終了後の復旧**: `--test-threads=4` を 3 回反復して失敗 0、`Busy` 0 件。`FD_CLOEXEC` を直接検査する試験はない。
- **Python ランナー**: 8 件成功（合成のみ）。ランナーの Notion 429・`RequestBlocked` の分類は既存の Python 試験の範囲外。
- 比較スクリプト（`compare_faults.py`・`budget_compare.py`）に任意の `--completed` を追加（既定は不変）。

### 未検証と残るリスク

- macOS での 1,000 件・20 回の全条件・遅延・ストレス。時間はバッテリー駆動・メモリ圧・他アプリ常駐下の 1 日・1 台の値。
- 実際の LaunchAgent・Keychain・実 Notion の ignored 試験 4 件は未実行。

### 最終レビュー後の追記

- `bench/server.rs` の修正は、`InvalidInput`（macOS の `EINVAL`）だけを許容し、それ以外のエラーと 0 秒の timeout は panic する形に改訂した（最初の版は失敗で `return` し、受信済みの要求を落としうるため）。改訂後に全回帰（通常 1,058・全機能 1,129 ×3、各 4 ignored）・fmt・Clippy・`git diff --check`・Python 8 件をやり直して成功。
- 比較スクリプトの入力検査を `macos/script_selftest.py` で確認。macOS の生ログは Git 対象外の `~/am-bench-archive/5e-5e-macos-20261202/`（SHA-256 照合済み）。
- Windows との件数差（通常 +8、全機能 +2、ignored +3）は、Windows の一覧が未保存のため 1 件単位では未照合。確認済みと推測の内訳は [macos/README.md §3.1](benchmarks/5e-5e/macos/README.md)。

### 次の工程：Ubuntu の検証（利用者の指示を受けてから。Ubuntu には未接続）

重点項目は [NEXT-PLATFORMS.md §7](benchmarks/5e-5e/NEXT-PLATFORMS.md): `flock`・子プロセス・FD 継承、非 Windows の合成サーバー経路と EINVAL 対応の確認、Linux のピークメモリ、期限と要求予算、Windows・macOS との要求数比較、同一機器の変更前後（AC 電源）、障害・処理予算、macOS で未検証の項目。5E-6 は着手しない。
