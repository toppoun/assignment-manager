# 開発引き継ぎ

一時的な進捗と次の工程を記録する。永続的なルールは [AGENTS.md](../AGENTS.md) を参照する。工程が進んだらこの文書を更新する。

## 現在の状態（2026-11-30）

- ブランチ `feature/notion-sync`。製品コードの基準は `d706e8680f8aea812edb3af8f58b201d361b9434`（`feat(todoist): guard backup restoration and safely cancel restores`）。その上に文書コミット `f4d62e9`（`docs: establish agent guidelines and development handoff`）がある。
- Phase 3E-5B-3C-3 まで完了。開発環境を macOS（Codex）から Windows 11（Claude Code）へ移行し、Phase 3E-5W の Windows ベースライン検証を実施した（承認済み）。macOS（Apple M2、Claude Code）で Phase 3E-5C-1A の `Busy` 原因調査を行い、承認された。Phase 3E-5C-1B で、lib と bin のテスト基盤の修正を実装した（未コミット、レビュー待ち）。`tests/cli.rs` は問題が再現していないので変更していない。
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
| macOS 26（Apple M2、Rust 1.97.1） | 3E-5C-1B（2026-11-30） | 既定並列の全回帰3回で、通常版は867成功・4件 ignored、全機能版は921成功・4件 ignored。両構成とも毎回 lib・bin・`tests/cli.rs`・doctest まで実行され、失敗0。bin の既定並列40回は両構成とも全回成功。予期しない `Busy` 0件。両構成の Clippy・fmt・`git diff --check` 成功。詳細は下記 |
| Windows 11（x86_64 MSVC、Rust 1.97.1） | 3E-5W（2026-11-30） | 通常版858件成功・1件 ignored、全機能版918件成功・1件 ignored、失敗0件。重点反復は両構成5回とも成功、`Busy` なし。両構成の Clippy・fmt・`git diff --check` 成功。詳細は下記 |

詳細は [TODOIST-STATE-RECOVERY.md の Phase 3E-5C 引き継ぎ](TODOIST-STATE-RECOVERY.md#phase-3e-5c-への-macos-並列テスト引き継ぎ) を参照する。

## 未解決の問題

- **macOS 並列テストの `State(Busy)`**。原因（5C-1A で特定）は、子プロセス生成から `exec` までの FD 継承による `flock` の `WouldBlock`。5C-1B で lib（プロセス内 `RwLock` ゲート）と bin（テスト範囲の排他）のテスト基盤を修正し、両方で再発しなくなった（レビュー待ち）。`tests/cli.rs` は同じ機構が理論上あり得るが、再現していないので変更していない。詳細は下記「Phase 3E-5C-1B」。

## OS ごとの未検証事項

| OS | 未検証 |
| --- | --- |
| Windows | 既定並列の全件回帰の反復（3E-5W では各構成1回のみ）。`MoveFileExW` の書き抜きが電源断後に保たれるか、他プロセスが開いている稼働 DB の置換時の挙動（ウイルス対策・インデクサーによる共有違反を含む）。CLI バイナリ（`tests/cli.rs`）経由の Todoist 操作は重点反復の対象外 |
| macOS | `tests/cli.rs` の同じ機構による `Busy`（理論上あり得るが、単独実行15回と全回帰9回で再現なし、未対策） |
| Linux | 全件回帰、復元・取り消し、強制終了、排他 |
| 全 OS | 物理的な電源断とストレージ媒体の永続性 |

## 次の工程

1. Phase 3E-5W：Windows 移行後のベースライン検証（承認済み）
2. Phase 3E-5C-1A：macOS `State(Busy)` の原因調査（承認済み）
3. **Phase 3E-5C-1B**：テスト基盤の修正（lib・bin とも実装済み、レビュー待ち）

5C-1A・5C-1B は macOS 上の Claude Code で実施する。Windows の結果だけで完了としない。
4. Phase 3E-5C-2：別プロセス間の CLI 排他
5. Phase 3E-5C-3：外部変更・計画失効・競合保護
6. Phase 3E-5D：実環境での所有権保護
7. Phase 3E-5E：性能測定・API 要求数の改善
8. Phase 3E-5F：最終レビュー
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

## Phase 3E-5C-1B：macOS 並列テストの `Busy` 修正（2026-11-30、レビュー待ち）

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
