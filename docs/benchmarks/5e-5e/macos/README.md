# Phase 3E-5E-5E-3 macOS クロスプラットフォーム検証（2026-12-02）

最適化後の製品（HEAD `6f9fc8b`）の macOS での互換性・安全性・性能の検証。Windows（[../windows/README.md](../windows/README.md)）の結果は変更していない。**製品コードは変更していない**。変更したのは測定基盤（Rust のテスト用合成サーバー 1 か所と、比較スクリプト 2 本の任意オプション）だけ（§9）。実 API・資格情報・Keychain・`local/`・実 StateStore・実 LaunchAgent には触れていない。値はすべて合成サーバー（ループバック）と一時 StateStore による。

区分は性能計画と同じ: **[実測]**、**[導出]**、**[推測]**、**[未測定]**。

## 1. 結論

1. **全回帰は失敗 0** [実測]。通常版 1,058 成功・4 ignored、全機能版 1,129 成功・4 ignored（3 回、毎回同じ）。fmt・両構成の Clippy・`git diff --check` は成功。ただし**最初の実行で、macOS 専用の測定基盤の問題を 1 件見つけて修正した**（§9。製品の問題ではない）。修正後に全回帰と静的検査を最初からやり直し、上の値は修正後。
2. **Windows と要求数が完全一致** [実測]。通常規模 48 条件・129 段階で、Notion・Todoist の要求数、Capture、個別 GET、書き込み、コミットの差は **0**（`compare_perf.py --cross-platform`）。障害 59 シナリオ × `base`・`observed`（完了済み 100）の 118 行も、周期数・要求数・書き込み・保留・未解決の意図が **すべて一致**。処理予算 13 シナリオ（完了 100）の 48 周期の選択・延期・適用も一致。
3. **期限（1.2 秒）**: 10 経路 × 6 形の 60 ケースで、期限を超えて HTTP は続かなかった。**最長 1.208 秒**（Windows は 1.22 秒）。4 回の実行で同じ [実測]。
4. **同一機器の変更前（`b22d4f0`）→変更後**: Todoist の要求が減る条件は p50 が **0.41〜0.75 倍**（中央値 0.52）に短縮、要求数が変わらない条件は **1.01〜1.02 倍**（中央値、2 回の測定）。Notion・書き込み・コミットは同じ [実測]。
5. **排他ロック・子プロセス・強制終了後の復旧** の試験は、既定並列・`--test-threads=4`・3 回の反復で失敗 0 [実測]。
6. **安全性の問題は見つからなかった**。測定基盤の検査（dry-run の書き込み 0、確認済み計画を超える書き込み 0、二重適用 0）はすべての段階で通った。
7. **Ubuntu への移行**: 可能と判断する（§12）。ただし条件がある。

## 2. 測定環境 [実測]

| 項目 | 値 |
| --- | --- |
| OS | macOS 26.6.2（Darwin 25.6.0、build 25G83） |
| CPU・アーキテクチャ | Apple M2、arm64、8 論理 CPU |
| メモリ | 16 GiB（開始時: 使用 15 GB、うち圧縮 約 7 GB、未使用 約 83 MB。**メモリの余裕は少なかった**） |
| ディスクの空き | 約 29 GiB（`/System/Volumes/Data`） |
| 電源 | **バッテリー駆動**（96%、放電中）。AC 電源ではなかった。省電力設定は確認も変更もしていない |
| 測定時の負荷 | Claude アプリ・Chrome・VS Code などが常駐。開始直後の load average は 23（直前の別作業の影響）、測定の開始時は 3〜8（自分のビルドを含む）。CPU 使用率は idle 約 67〜77% |
| rustc・cargo | 1.97.1 / 1.97.1 |
| Python | 3.13.5（anaconda） |
| コミット | `6f9fc8b`（`feature/notion-sync`）。作業ツリーはクリーンから開始。測定基盤の修正（§9）が未コミットで残る |
| 変更前の製品 | `b22d4f0` を `git archive` で別の作業場所に書き出して別にビルド。現在のブランチ・作業ツリーは変えていない |
| TMPDIR | `export TMPDIR="$(realpath "$TMPDIR")"` で正規化（`/var` のシンボリックリンクを解消） |
| ビルド | `--locked --offline`、release（測定）。依存の不足なし。依存関係・OS 設定は変更していない |

**環境の制約**: AC 電源でなく、メモリの余裕が少なく、他のアプリが動いていた。この影響は時間にだけ及ぶ（要求数・書き込み数は影響しない）。下の時間の値は、**同じ機器で変更前後を交互に 2 回ずつ**測り、再現を確認した（§6）。それでも絶対値は「この日のこの機器」の値で、他の機器・条件には一般化しない。

## 3. 全回帰 [実測]

終了コードは各コマンドを個別に記録した（[regression/](regression/)）。直列、並行なし。

| 実行 | 結果 |
| --- | --- |
| `cargo test --locked --offline`（通常版） | 終了 0。**1,058 成功・0 失敗・4 ignored**（lib 979＋3 ignored、bin 45＋1、`tests/cli.rs` 22、その他 6・6） |
| `cargo test --locked --offline --all-features`（3 回） | 終了 0 ×3。**1,129 成功・0 失敗・4 ignored**（lib 1,014＋3、bin 76＋1、`tests/cli.rs` 27、その他 6・6）。3 回とも同じ |
| `cargo fmt --all --check` | 終了 0 |
| Clippy（通常・`--all-features`、`-D warnings`） | 終了 0・0 |
| `git diff --check` | 終了 0 |

最初の実行（修正前）も同じ件数・失敗 0 だった（[regression/test-results-pre-fix.txt](regression/test-results-pre-fix.txt)）。件数が同じなのは、修正が試験を増減させないため。

### 3.1 Windows との件数の差の内訳

Windows は通常版 1,050 成功・1 ignored、全機能版 1,127 成功・1 ignored。

| | Windows | macOS | 差の原因 |
| --- | --- | --- | --- |
| lib | 979 / 1,014（各 1 ignored） | 979 / 1,014（各 3 ignored） | 成功件数は**一致**。ignored の差 2 は macOS 専用の `notion::http_tests::verification_live`（実 Notion。2 件。`#[cfg(target_os = "macos")]`） |
| bin | 45 / 81 | 45 / 76（各 1 ignored） | 全機能版は Windows のほうが 5 件多い（Windows 専用の cfg。[推測]） |
| `tests/cli.rs` | 14 / 20 | 22 / 27 | macOS が +8 / +7。`tests/cli.rs` の macOS 専用の試験（recurring CLI など約 10 件）が Windows 専用（約 2 件）より多い（cfg の出現から。[推測]） |
| その他・doctest | 6・6 | 6・6 | 同じ |

合計: 通常版 +8（1,058 − 1,050）、全機能版 +2（1,129 − 1,127）、ignored +3。**Windows のテスト名一覧は保存されておらず、1 件単位の照合はできない**（Windows では再実行していない）。macOS の一覧は [regression/test-list-macos-normal.txt](regression/test-list-macos-normal.txt)（1,062 件＝成功 1,058＋ignored 4）、[全機能版](regression/test-list-macos-all.txt)（1,133）、[ignored](regression/test-list-macos-ignored.txt) に保存した。

- **確認済み**（macOS の一覧とソースの `cfg`）: ignored の 4 件の内訳。lib の成功件数が Windows と同数（979・1,014）で、差は bin と `tests/cli.rs` にだけあること。`tests/cli.rs` の項目単位の `cfg`: macOS 専用 7、Windows 専用 1（＋全機能版の Windows 専用 1）、両 OS 共通 2。`src/cli/tests.rs`: macOS 専用 4、Windows 専用 2（＋全機能版 2）。`webclass_browser::macos` の 3 件と `verification_live` の 2 件は macOS 専用。
- **推測**（確認できていない）: 通常版 +8・全機能版 +2 のうち、項目単位の `cfg` で説明できるのは一部。残りはモジュール単位の `cfg`（`bin` 側の Windows 専用の試験 5 件など）や関数内の `cfg` によると考えるが、1 件ずつは突き合わせていない。**差の内訳の全体は未確定**。
- ignored +3: macOS 専用の 3 件（`verification_live` 2、`webclass_browser::macos` 1）に加え、Keychain 1 件（Windows 側の ignored 1 件に相当すると推測）。Windows の ignored が何かは未確認。

**4 件の ignored（macOS）** はすべて実環境が必要で**実行していない**: `verification_live_differential`・`verification_live_recurring`（実 Notion）、`webclass_browser::macos::…::chrome_driver_cleans_up_when_the_cli_disconnects`（対話的な macOS セッション・Chrome が必要）、`cli::credentials::native::macos_keychain_round_trip`（実 Keychain）。Windows の 1 件が何かは今回確認していない。

## 4. 排他ロック・子プロセス・合成サーバー・期限（重点）[実測]

修正前の最初の実行で、次を**直列**で実行した（ログ: `target/am-bench/macos-logs/`、終了コードは [regression/focus-exit-codes.txt](regression/focus-exit-codes.txt)）。

| 対象 | 結果 |
| --- | --- |
| `bench::server_tests`（12 件。保持接続・`status: 0` の保持・`drip_ms` の分割送信・終了） | 12 成功（30 秒） |
| `todoist_sync::apply::tests::integrated_tests::bench`（132 件） | 132 成功（56 秒） |
| `--test-threads=4` を **3 回** 反復: lib の writer・contention・process_lock・spawn・crash_tests（54 件） | 3 回とも 54 成功 |
| 同: `tests/cli.rs` 全体（27 件。`a_second_process_is_rejected_and_a_killed_process_releases_the_lock`、`todoist_cli_processes_are_refused_while_another_process_owns_the_writer` を含む） | 3 回とも 27 成功 |
| 同: bin 全体（76 件＋1 ignored） | 3 回とも 76 成功 |

- **Writer lock**: `process_lock_excludes_writers_but_allows_preview_and_releases_after_exit`、`hold_writer_in_child`、`integrated_apply_fails_before_network_when_a_distinct_process_holds_the_writer`、`restore_stop_cannot_start_while_apply_or_recover_owns_the_writer` が成功。
- **子プロセス起動時のロック継承**: `writer_reopen_survives_concurrent_child_spawns`（5C-1B の spawn gate が守る窓）が、3 回の反復と全回帰の両構成で成功。**「`FD_CLOEXEC` が付いていること」自体を検査する試験はない**（製品コードに `FD_CLOEXEC` の記述はなく、5C-1A の原因は fork から exec までの窓）。今回も `Busy` は 0 件で、**窓が閉じていることの直接の証明ではなく、再発しなかったという観測**。
- **強制終了後の復旧**: `crash_tests`（`killed_*`・`sqlite_faults::*`・`hot_journal_*`・`restore_stop_*`・`sync_process_child`）が全回帰・反復で成功。`bench_run` は子プロセスを起動せず、合成サーバーはプロセス内のスレッド。
- **非 Windows の合成サーバー経路**（`wait_for_request` のブロッキング読み取りが `shutdown` と timeout で終わる経路）: Windows で実行されていなかった経路。`server_tests` が成功し、`deadline_tests`・`bench_run`・`bench_faults` の全体が成功した。**この経路で macOS 専用の問題を 1 件見つけた**（§9）。
- **メモリ測定**: `bench_run` が macOS のピークメモリを記録し、全条件で値が出た（Windows と同じ列。異常サンプル 0）。
- **429・期限・要求予算**: §5・§8・`bench::…::rate_limit_tests`・`budget_tests` が全回帰で成功。

## 5. 期限（5E-5E-1 の macOS での再検証）[実測]

`deadline_tests`（6 件）。クライアントの timeout は 30 秒で、**期限（1.2 秒）だけが総時間を止める**構成。10 経路 × 6 形（無応答、ヘッダー遅延、成功本文の分割、エラー本文の分割（429・503）、途中切断）の 60 ケースと、`Retry-After` 4 秒（Todoist・Notion）・送信間隔 5 秒・予算 6 回と無応答の同時の 4 ケース。[deadline-matrix.txt](deadline-matrix.txt)（最後の実行）。

| 項目 | macOS | Windows |
| --- | --- | --- |
| 60 ケースの経過の最長（4 回の実行） | **1.207〜1.208 秒** | 1.22 秒 |
| 期限（1.2 秒）を超えた分 | 約 7〜8 ms | 約 20 ms |
| 期限より早く終わったケース | 13 件（途中切断 9 件が 0.5〜0.7 秒、Notion の 503 の分割 4 件が 2〜5 ms）。3 回の実行で同数 | 同じ型のケース（切断、Notion の 503）が早く終わる |
| `Retry-After`・送信間隔・予算との競合 4 ケース | 2〜6 ms で終了 | 6〜11 ms |
| 返却の後の送信・書き込み要求・DB の変化 | 0・0・なし（試験が検査して成功） | 同じ |
| 不完全な確認の成功扱い | なし（`complete()` が偽、`stop` か `ReadFailed`/`NotRead`） | 同じ |

- **実測値と試験の許容幅は別**: 実測の超過は最大約 8 ms。試験の判定の上限は「期限＋6 秒」（OS のスケジューリングで落ちないための許容幅）。macOS の小さな時間差（Windows の 20 ms と 8 ms）は欠陥とはみなさない。
- 最後の祖先が期限で切れた場合に停止の理由が出ない（`stop=None`、確認は不完全）、Notion の成功本文が期限で切れると `Timeout` でなく `Transport` になる、は Windows の観察（§2.2）と同じで、macOS でも同じ出力だった（欠陥ではない）。
- 修正前の最初の実行では、`TricklingError(503)` の実行中に合成サーバーのスレッドで panic（`EINVAL`）が 1 回出た。試験は成功したが、macOS 専用の測定基盤の問題として修正した（§9）。**修正後は 3 回の実行と全回帰で panic は 0**。

## 6. 性能 [実測]

### 6.1 Windows との要求数の比較（通常規模 48 条件）

`normal.json`（Windows と同じ 48 条件）、release、`--locked --offline`、seed 固定、本測定 1・暖機 0、`--test-threads=1`。[counts-normal48.csv](counts-normal48.csv)、比較 [counts-vs-windows.compare.csv](counts-vs-windows.compare.csv)。

```
python3 docs/benchmarks/5e-5e/windows/compare_perf.py --cross-platform \
  docs/benchmarks/5e-5e/windows/baseline-normal48.csv counts-normal48.csv OUT.csv
→ 129 rows compared, 0 differences
```

Notion 要求・Todoist 要求・Capture・観測・個別 GET・書き込み・コミットの全列が一致した。異常サンプル 0。計画・適用の結果は、測定基盤が各段階で検査して成功した（検査に失敗すれば測定が止まる）。**DB の大きさと journal の下限は `--cross-platform` で検査していない**（機器・OS 依存）。絶対時間・ピークメモリも一致を要求していない。

### 6.2 同一機器の変更前（`b22d4f0`）と変更後（`6f9fc8b` ＋測定基盤の修正）

Windows の `control.json`（14 条件・39 段階）、暖機 1・本測定 20、直列、release。**変更前 → 変更後 → 変更前 → 変更後の順に 2 往復**した（機器の状態の揺れを見るため）。順序と時刻は [regression/timing-run-order.txt](regression/timing-run-order.txt)。結果: [time-before-1.csv](time-before-1.csv)・[time-after-1.csv](time-after-1.csv)・[time-before-after-1.compare.csv](time-before-after-1.compare.csv)（2 回目は `-2`）。`compare_perf.py --samples 20`（同一機器なので `--cross-platform` なし）の結果は **2 回とも 39 行・差 0**（Notion・書き込み・コミット・最終 DB の大きさ・journal の下限が同じ、Todoist の増加なし）。

| 区分（`ba_summary.py`） | 段階数 | p50 の変更後／変更前（中央値、範囲） | 往復 1 | 往復 2 |
| --- | --- | --- | --- | --- |
| Todoist の要求が減る | 19 | | 0.515（0.426〜0.746） | 0.518（0.413〜0.752） |
| 要求数が変わらない | 15 | | 1.011（0.987〜1.044） | 1.022（1.000〜1.091） |
| Todoist 要求の合計（status 以外） | | | 30,371 → 11,465 | 同じ |

代表条件（周期 0、p50、往復 1 の値。往復 2 もほぼ同じ）:

| 条件 | 段階 | Todoist 要求 | p50（変更前 → 変更後） | 比 |
| --- | --- | --- | --- | --- |
| `b8-c100-h0` | dry-run | 103 → 3 | 15.4 → 7.1 ms | 0.46 |
| `b8-c1000-h0` | dry-run | 1,003 → 3 | 96.1 → 43.2 ms | 0.45 |
| `b8-c1000-h0-update1` | apply | 2,008 → 8 | 220.1 → 113.3 ms | 0.52 |
| `b8-c5000-h0` | dry-run | 5,003 → 3 | 483.7 → 206.2 ms | 0.43 |
| `b3-update1-c100` | apply | 208 → 8 | 59.8 → 44.6 ms | 0.75 |
| `b4-createupdate-c100` | apply | 851 → 51 | 165.0 → 104.0 ms | 0.63 |
| `b4-mix6-c1000`（候補あり、休止無効） | apply | 8,084 → 8,084 | 822.4 → 827.3 ms | 1.01 |

- 要求が減る条件は短縮し、変わらない条件は同等。これは Windows（r2 比 0.54〜0.53、同日の変更前との比 1.02）と同じ傾向。
- 往復 2 の `b4-mix6-c1000` の dry-run は 99.7 → 108.8 ms（1.09）、p95 が 131 ms と、**往復 1 より揺れた**。バッテリー駆動・他のアプリが動いている環境の影響と考える（再現はしていない）。要求数は同じで、製品の変化ではない。**この外れ値は除外せず記録に残した**。
- 時間は「ループバックの合成サーバー」の値で、実 API の応答時間ではない。Windows の絶対時間とは比べない。

## 7. 障害（完了済み 100 件）[実測]

`AM_BENCH_FAULTS=100`、`base` と `observed`、release、直列。比較スクリプトが 100・1,000 の両方を要求するため、`--completed` を追加した（§9）。[faults/](faults/)

- **Windows と比較**（[faults/windows-comparison-100.csv](faults/windows-comparison-100.csv)、`platform_fault_compare.py`）: 59 シナリオ × 2 条件 = **118 行がすべて一致**（周期数・収束周期・段階数・Notion/Todoist 要求・個別 GET・再試行・失敗応答・到達した書き込み・適用された書き込み・二重の書き込み・最大の要求数・打ち切り（blocks）・保留・未解決の意図）。
- **`compare_faults.py --completed 100`**（5E-3 の記録との比較）: 59 行、終了 0。`count_check` は全行 `ok`（クラス: `same` 5、`changed` 37（休止の効果など、Windows の §5.1 と同じ区分）、`new` 17）。
- 注入先への到達: `observed` の注入ありシナリオは失敗応答が 1 以上（ハーネスが未到達を失敗にする）。`get-persistent-1` の base 27 → observed 30 など、Windows と同じ値。
- 検査項目の対応: 休止の回避（`base` と `observed` の差が Windows と一致）、実際の障害処理への到達（`observed`）、429 の打ち切り（`todoist-429-*`、`ancestor-429`、`section-429` は `blocked`・書き込み 0・6 周期）、Notion の遮断（`notion-blocked`）、祖先・セクションの失敗（`ancestor-*`・`section-*`）、書き込み後の読み戻し（`write-readback-503`）、結果不明の復旧（`write-lost-*`・`write-429-*`・`unresolved-3`）、矛盾診断（`contradiction-*`）、安全上限（`*-over-limit`）。いずれも Windows と同じ周期数・書き込み数。
- 最大の 1 段階: `get-persistent-10` の 13.4 秒（失敗 10 件×3 試行×周期の再試行待機。Windows の 1,000 件の値は 13.1 秒）。
- ハーネスの安全検査（dry-run の書き込み 0、計画を超える書き込み 0、二重適用 0）は実行中に一度も失敗しなかった。完了済み 1,000 件は測っていないので、1,000 件についてはこの結果は何も言っていない。

## 8. 処理予算（完了済み 100 件）[実測]

[budget/](budget/)（`budget_compare.py --completed 100`。`budget-*` 9 シナリオ＋`nobudget-*` 4 シナリオ、48 周期。**問題 0**）。

- 作成 60・予算 20（`budget-semester-start`）: 周期 0 に 25（作成 20）、延期 → 以降の周期へ。作成は各周期 20 以下、候補はすべて適用、二重作成 0。
- 種類別の独立した予算（`budget-mix`、各 1）、更新（`budget-update-8`、3）、Todoist 完了（`budget-complete-6`、2）、取り消し＋更新（`budget-revocation-and-update`）、安全上限超過（`budget-over-limit`: 書き込み 0）、外部変更による途中停止（`budget-external-change`）、障害と復旧（`budget-429-mid-apply`、`budget-write-lost`）。
- **Windows の `budget/` と比較**（完了 100 の行）: 13 シナリオの合計（周期数・適用数・要求数・最大 apply の要求と書き込み・未解決）と、48 周期の選択数・延期数・休止・要求数・block が**すべて一致**。
- `nobudget-*`: `bench_faults` は `AM_BENCH_ONLY` なしでも `nobudget-*` 4 件を測るので、別に `AM_BENCH_ONLY=nobudget-` の実行（再測定）もした。**同じ 4 シナリオの値は 2 回の実行で一致**。`budget_compare.py` には片方だけを渡した（両方を渡すと「二重に測定」で失敗する。意図した動作）。
- 予算超過 0、承認外の操作 0、二重適用 0（`budget_compare.py` と測定基盤の検査）。**どの候補が選ばれたかは、通常の回帰の `budget_tests`（成功）が確かめる**。件数だけの検査である点は Windows と同じ。

## 9. 修正した測定基盤・スクリプト

製品コードの修正はない。

| 変更 | 内容 | 理由 |
| --- | --- | --- |
| `src/todoist_sync/integrated/execution/bench/server.rs`（テスト用の合成サーバー） | `serve` の 2 か所の `set_read_timeout(..).unwrap()` を小さな関数 `set_read_timeout` にした。**`InvalidInput`（macOS の `EINVAL`）だけを許容**し（timeout を設定せずに先へ進む。次の読み取りが、閉じた接続なら即座に接続を終え、受信済みの要求は通常どおり処理される）、**それ以外のエラーと 0 秒の timeout は従来どおり panic**。要求を読む前に黙って接続を切ることはしない（最終レビューで、最初の版の「失敗したら return」が、受信済みの要求を落としうるので改めた） | **macOS 専用の問題**。接続を既に閉じたクライアントの socket に対する `setsockopt` が macOS では `EINVAL` を返し、サーバーの接続処理のスレッドが panic した（`deadline_tests` の `TricklingError(503)` の実行中に 1 回。Windows は `WSAPoll` の別経路を使うので、起きないと推測する [推測]）。panic すると `broken` が立ち、後で `log_since` が「記録が不完全」で失敗しうる（間欠的な失敗の原因になりうる）。クライアントが閉じた接続を、他の「クライアントが閉じた」と同じに扱う。**期待値・timeout の値・検査は変えていない**。Windows の経路への影響: 成功時の動作は従来と同じ（`wait_for_request` の `WSAPoll` 経路も未変更）。Windows で `set_read_timeout` が `InvalidInput` を返す場面（0 秒の timeout のほかにあるか）は未確認で、今回は Windows で再実行していない [未検証]。Ubuntu: Linux は閉じた接続への `setsockopt` が通常失敗しないので、この分岐は使われない見込み [推測。未検証] |
| `windows/compare_faults.py`、`windows/budget_compare.py` | 任意の `--completed LIST`（既定 `100,1000`） | 100 件だけの検査を厳密に指定する。**既定の動作は変えていない**（Windows の入力から `fault-compare.csv` を再生成するとバイト単位で一致、下の確認）。指定した件数の全シナリオが必須で、**指定外の件数の行は「求めていない」としてエラー**（黙って除外しない） |
| `macos/platform_fault_compare.py`（新規） | Windows の 100 件の行と、シナリオごとに全カウントを突き合わせる | `nobudget-*` は件数と名前を固定して別ファイルへ分ける（4 件ちょうど必須） |
| `macos/ba_summary.py`（新規） | 変更前後の `compare_perf.py` の出力を、Todoist 要求の増減で分けて p50 の比を集計。空・重複行・`--rows N` との不一致は終了 1 | |
| `macos/script_selftest.py`（新規） | 比較スクリプトの入力検査の自己試験（欠落・重複・指定外の件数・base と observed の不一致・不正な `--completed`）。`python3 -B docs/benchmarks/5e-5e/macos/script_selftest.py` で 3 件成功 | |

`budget_compare.py` は自己試験に含めず（入力の JSONL が Git 対象外のため）、手で確認した: `--completed 1000` を 100 件だけの入力に与える・同じ入力を 2 回渡す・`budget-mix` を除く・`--completed 100,1000` を 100 件だけの入力に与える、のいずれも終了 1。正しい入力（`--completed 100`）は 13 シナリオ・48 周期・問題 0。なお `compare_faults.py` は、既定でも 100・1,000 以外の件数の行をエラーにする（従来より厳しい方向の変更だけ）。

確認: 既定の `compare_faults.py`（Windows の入力）の出力は `windows/fault-compare.csv` とバイト単位で一致、`--completed 100` に 1,000 件の行を与えると 1 で終了、既定の `budget_compare.py` に 100 件だけを与えると「1,000 件が欠落」で 1 で終了。

Rust の試験コードを変更したので、**両構成の全回帰（通常 1 回・全機能 3 回）と fmt・Clippy・`git diff --check` を最初からやり直した**（§3 の値は修正後）。

## 10. macOS 専用の LMS 同期（Python ランナー）[実測]

`python3 -B -m unittest discover -s tests -p 'test_recurring_runner.py' -v`: **8 件成功、0 失敗**（[regression/python-runner.txt](regression/python-runner.txt)）。偽の CLI と偽の通知、一時ディレクトリ。`launchctl` は呼ばれない。plist はテンプレートの読み取りだけ。LaunchAgent の起動・登録・変更、`notify-recurring-sync.sh` の実行、`macos/install-operation-cli.sh` の実行はしていない。

- 失敗の分類と通知の 1 回化、通知失敗の記録、診断の秘匿、webclass 設定と未固定バイナリの拒否、ログの 3 世代、重複起動の拒否、LaunchAgent の周期（hourly）が成功。
- **Notion の 429・`RequestBlocked` の診断**: Python のテストにはなく、Rust 側が持つ。`cli::todoist::tests::loopback::rate_limits`（5 件）が `notion_rate_limited`・`notion_request_blocked`・2 サービスの分離表示を確認して成功。`course_rules::recurring` の試験を含む 30 件が成功（[regression/lms-rust.txt](regression/lms-rust.txt)）。**ランナーが `notion_rate_limited`・`notion_request_blocked` をどう分類するか（`scripts/run-recurring-sync.py` の `service` など）は、既存の Python 試験が直接検査していない**（試験は network・authentication・busy・write_blocked だけ）。試験は追加していない。未検証として §11 に記す。
- macOS 専用の CLI 分岐（`#[cfg(target_os = "macos")]`、`tests/cli.rs` の recurring CLI など）は、全回帰の `tests/cli.rs`（通常 22・全機能 27）に含まれて成功。
- LMS 同期の既存の回帰（lib の `recurring_*`・`course_rules`）は全回帰で成功。
- Keychain・実 LMS・実 Notion・実 Todoist には触れていない。

## 11. 未検証事項と残存リスク

- **1 件単位の照合**（Windows との件数の差の内訳）は未実施。cfg の出現からの推測を含む（§3.1）。
- **`FD_CLOEXEC` の直接検査はない**。macOS の `Busy` は 3 回の反復と全回帰で 0 件だが、これは再発しなかったという観測（確率的な事象。5C の既知の限界と同じ）。
- **1,000 件**の障害・処理予算、**20 回の全 59 条件**の時間、ストレス 11 条件、遅延（往復 50〜300 ms）、5,000 件の障害は **macOS で未測定**。要求数の一致は完了済み 100 件までの確認。
- **時間**: バッテリー駆動・メモリ圧・他のアプリの常駐。変更前後は交互に 2 往復して同じ傾向を確認したが、1 日・1 台。`b4-mix6-c1000` の dry-run が往復 2 で 1.09 倍だった（要求数は同じ。環境の揺れと考える。再現していない）。
- **ignored の 4 件**（Keychain・実 Notion 2・Chrome の対話セッション）は実環境が必要で、実行していない。Windows の ignored 1 件との対応も未確認。
- 実際の LaunchAgent・`launchctl`・通知・Keychain は未検証。ランナーの Notion 429・`RequestBlocked` の分類は、Python の既存試験の範囲外で未検証（Rust 側の診断は検証済み）。
- 生ログは `target/am-bench/`（`cargo clean` で消える）と、Git 対象外の写し（§14）。
- 残るボトルネック（休止が無効な周期の O(K)、Notion の query、429 の長期化）は Windows と同じ（製品の設計上の事項で、今回の対象外）。

## 12. Ubuntu への移行可否

**移行できると判断する**。理由: 両構成の全回帰が失敗 0、非 Windows の合成サーバー経路・期限・排他・子プロセスの試験が通り、要求数・書き込み・障害・予算が Windows と一致した。Ubuntu で重点的に見ること（[../NEXT-PLATFORMS.md](../NEXT-PLATFORMS.md) §3）:

- macOS で見つけた `set_read_timeout` の `EINVAL` は macOS 固有（BSD 系）と考えるが、Linux では起きないことを確認する（修正で、起きても無害になる）。
- `flock`（FD の継承の窓）、`bench` の `wait_for_request` の非 Windows 経路（今回 macOS で通った）。
- 件数の差は OS 別の `cfg` による（macOS 専用の試験は Linux では実行されない）。

## 13. 成果物と再現

| ファイル | 内容 |
| --- | --- |
| `counts-normal48.csv`、`counts-vs-windows.compare.csv` | 48 条件の要求数（本測定 1）と Windows 基準との比較（差 0） |
| `time-{before,after}-{1,2}.csv`、`time-before-after-{1,2}.compare.csv` | 同一機器の変更前後（`control.json`、20 回・暖機 1、2 往復） |
| `faults/` | 障害 100 件（`base`・`observed`）、5E-3 との比較、Windows との 118 行の比較、`nobudget-100.csv`、実行順 |
| `budget/` | 処理予算の周期ごとの記録と合計（100 件） |
| `deadline-matrix.txt` | 期限の 60 ケースと待機 4 ケースの出力（最後の実行） |
| `regression/` | 全回帰の件数、終了コード、重点試験、Python、LMS 関連の試験、実行順 |
| `platform_fault_compare.py`、`ba_summary.py` | 集計 |

```sh
# 手順は ../NEXT-PLATFORMS.md。出力名は STAMP で毎回新しくする
export STAMP="$(date -u +%Y%m%dT%H%M%SZ)"; export TMPDIR="$(realpath "$TMPDIR")"
# 100 件の障害の比較
python3 docs/benchmarks/5e-5e/macos/platform_fault_compare.py OUT_DIR \
  docs/benchmarks/5e-5e/windows/fault-results-base.csv docs/benchmarks/5e-5e/windows/fault-results-observed.csv BASE.csv OBSERVED.csv
python3 docs/benchmarks/5e-5e/windows/compare_faults.py --completed 100 OUT.csv docs/benchmarks/5e-3/fault-results.csv OUT_DIR/base-100.csv OUT_DIR/observed-100.csv
python3 docs/benchmarks/5e-5e/windows/budget_compare.py --completed 100 BUDGET_DIR BASE.jsonl   # nobudget- は BASE に含まれる
```

## 14. 生ログの保存（Git 対象外）

`~/am-bench-archive/5e-5e-macos-20261202/`（個人の機器に依存する場所。Git の管理外、新しいディレクトリ。既存の記録・生ログは変更していない）。`logs/`（全回帰・重点試験・測定の標準出力）、`jsonl/`（測定の生データ。変更前の製品の 2 本を含む）、`csv/`（集計）の 81 ファイル、7.4 MB。**コピー元とコピー先の SHA-256 を全ファイルで照合して一致**し、一覧を `SHA256SUMS`（写しは [regression/archive-SHA256SUMS.txt](regression/archive-SHA256SUMS.txt)）に保存した。合成サーバーの出力だけで、資格情報・実データは含まない（`ntn_`・`secret_`・`Bearer` の形の文字列を検索して 0 件。ファイル名・パスにユーザー名が含まれる）。

```sh
cd ~/am-bench-archive/5e-5e-macos-20261202 && shasum -a 256 -c SHA256SUMS   # 全件 OK
# 集計の再生成: 変更前後は jsonl/before-N-*.jsonl と jsonl/after-N-*.jsonl を summarize.py に渡す
python3 docs/benchmarks/5e-2/summarize.py OUT.csv ~/am-bench-archive/5e-5e-macos-20261202/jsonl/after-1-20261202T125719Z.jsonl
```

## 15. 最終レビュー後の検証（server.rs の改訂後）

`set_read_timeout` の改訂後に、`deadline_tests` を 3 回（panic 0）、`server_tests`、両構成の全回帰（通常 1 回・全機能 3 回）、fmt、両構成の Clippy、`git diff --check`、Python ランナー 8 件をやり直し、すべて成功（通常 1,058・全機能 1,129 ×3、各 4 ignored）。生ログは `logs/*-20261202T132050Z.log`。
