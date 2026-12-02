# macOS・Ubuntu での検証手順（5E-5E 以降）

Windows の結果（[windows/README.md](windows/README.md)）は、macOS・Ubuntu の検証済みを意味しない。**この文書の手順は、利用者の指示を受けてから実行する**（作成時点では接続も測定もしていない）。

## 0. 比較の原則

| 比べるもの | 比べ方 | 判定 |
| --- | --- | --- |
| 要求数、書き込み数、コミット数 | Windows の基準 CSV と**完全一致**（機器・OS に依存しない） | 一致しなければ調査（製品か測定基盤か） |
| 最終 DB の大きさ、journal の観測下限 | 機器・OS・SQLite の差が出るので**一致を要求しない**（`--cross-platform` で検査を外す）。同じ機器の変更前後では一致するはず | 同じ機器の変更前後だけで判定 |
| 絶対時間 | **機器間では比べない**（最適化の効果として扱わない） | 同じ機器・同じ日の変更前（`b22d4f0`）と変更後の比だけで判断 |
| 安全条件 | 測定基盤の検査（各段階で失敗にする）と通常の回帰。Windows の README §9 の区別に従う | 全項目達成 |

## 1. 共通の準備

- 実 API・資格情報・`local/`・実 StateStore には触れない。合成サーバー（ループバック）と一時 StateStore だけを使う。
- 測定中は他の作業と全回帰を並行させない。記録する: OS と版、CPU・論理 CPU 数、空きメモリ、電源・省電力の設定、rustc、開始時の CPU 使用率。
- OS 設定は変更しない。生ログは `target/` か Git の対象外に置き、**出力先は毎回新しい名前**にする（`bench_faults` は既存ファイルがあると失敗する。`bench_run` の既定名は日時で重ならない）。既存の記録は上書き・削除しない。
- 環境変数は実行ごとに設定し、終わったら必ず解除する（下の `unset`）。

```sh
export STAMP="$(date -u +%Y%m%dT%H%M%SZ)"        # 出力名に使う
# macOS だけ（/var がシンボリックリンクのため）:
export TMPDIR="$(realpath "$TMPDIR")"
```

## 2. ビルドと全回帰

```sh
cargo fmt --all --check
cargo clippy --locked --offline --all-targets -- -D warnings
cargo clippy --locked --offline --all-targets --all-features -- -D warnings
cargo test --locked --offline
for i in 1 2 3; do cargo test --locked --offline --all-features; done
git diff --check
```

- 件数の目安（Windows）: 通常版 1,050 成功・1 ignored、全機能版 1,127 成功・1 ignored、失敗 0。OS 別の `cfg` で件数は変わる（macOS 専用 `webclass_browser::macos`、Windows 専用 `windows_moodle_tls_tests` など）。1 件単位の照合が要る場合は `cargo test -- --list` の出力を保存する。
- 失敗したら、件数・スレッド数・OS・rustc を記録する。単独実行の成功だけで解消済みとしない。既存の試験の timeout や安全性の期待値を緩めない。
- `git archive` の木で Moodle の 2 件が失敗する問題（5E-5C）は別の課題として記録する。

## 3. Ubuntu の重点確認

1. **排他ロック**: `flock` は FD の継承で、macOS と同じ窓があると推定される（未検証）。`state` の競合、`tests/cli.rs` の別プロセス試験、`contention`、バックアップ・復旧の試験を、既定の並列と `--test-threads=4` で数回繰り返す。`busy_timeout`・ロック条件・再試行は変えない。
2. **子プロセス**: `crash_tests` と `bench_run`（子プロセスを起動・強制終了する）が通ること。
3. **非 Windows の合成サーバー経路**: `bench/server.rs` の `wait_for_request` は、Windows が `WSAPoll`、それ以外が「ブロッキング読み取りが `shutdown` と timeout で終わる」経路。後者は Windows で実行されていない。

```sh
cargo test --locked --offline --lib bench::server_tests
cargo test --locked --offline --lib deadline_tests -- --test-threads=2
cargo test --locked --offline --lib todoist_sync::apply::tests::integrated_tests::bench
```

確認すること: サーバーの終了が保持中の接続（`status: 0` の保持、`drip_ms` の分割送信）を待たずに終わる。`deadline_tests` の 70 秒前後の実行で失敗しない（期限 1.2 秒、終了は期限＋6 秒未満。落ちたら保持した応答が期限を超えて続いたことを疑う）。

## 4. 代表的な性能・障害条件

### 4.1 要求数・書き込み数・コミット数（Windows と完全一致）

通常規模の 48 条件を暖機 0・本測定 1 で実行し、Windows の基準と比べる。

```sh
export CARGO_TARGET_DIR=target/am-bench/build
export AM_BENCH=docs/benchmarks/5e-5e/windows/normal.json AM_BENCH_SAMPLES=1 AM_BENCH_WARMUP=0
export AM_BENCH_OUT="target/am-bench/plat-counts-$STAMP.jsonl"
cargo test --release --locked --offline --lib bench_run -- --nocapture --test-threads=1
unset AM_BENCH AM_BENCH_SAMPLES AM_BENCH_WARMUP AM_BENCH_OUT
python3 docs/benchmarks/5e-2/summarize.py "target/am-bench/plat-counts-$STAMP.csv" "target/am-bench/plat-counts-$STAMP.jsonl"
python3 docs/benchmarks/5e-5e/windows/compare_perf.py --cross-platform \
  docs/benchmarks/5e-5e/windows/baseline-normal48.csv "target/am-bench/plat-counts-$STAMP.csv" "target/am-bench/plat-counts-$STAMP.compare.csv"
```

- 基準は `baseline-normal48.csv`（`results-after.csv` から 48 条件・129 段階を抽出したもの）。ストレス 11 条件（`stress.json`）を足す場合は `baseline-stress11.csv` で別に比べる（5 回測定なら `--samples 5`）。
- 試行数を決めて実行する場合（時間の測定を兼ねる）は、通常規模 20 回なら `--samples 20` を加え、基準との比較は `--subset` で一部の条件だけでも行える。
- `compare_perf.py` が 0 differences で終われば、Notion・Todoist の要求数、書き込み数、コミット数が一致している。**DB の大きさと journal の下限は `--cross-platform` で検査しない**。

### 4.2 時間（同じ機器の変更前後）

```sh
# 変更前（5E-5A の直前）を別の場所へ。作業ツリーとブランチは変えない
BEFORE="$(mktemp -d)"; git archive b22d4f0 | tar -x -C "$BEFORE"
```

実行（変更前・変更後で同じ `control.json`、20 回・暖機 1、直列、同じ日に続けて）:

```sh
export AM_BENCH="$(pwd)/docs/benchmarks/5e-5e/windows/control.json" AM_BENCH_SAMPLES=20 AM_BENCH_WARMUP=1

# 変更前
( cd "$BEFORE" && CARGO_TARGET_DIR="$BEFORE/target" AM_BENCH_OUT="$(pwd)/before-$STAMP.jsonl" \
  cargo test --release --locked --offline --lib bench_run -- --nocapture --test-threads=1 )
# 変更後（作業ツリー）
CARGO_TARGET_DIR=target/am-bench/build AM_BENCH_OUT="target/am-bench/after-$STAMP.jsonl" \
  cargo test --release --locked --offline --lib bench_run -- --nocapture --test-threads=1

unset AM_BENCH AM_BENCH_SAMPLES AM_BENCH_WARMUP AM_BENCH_OUT
python3 docs/benchmarks/5e-2/summarize.py "target/am-bench/before-$STAMP.csv" "$BEFORE/before-$STAMP.jsonl"
python3 docs/benchmarks/5e-2/summarize.py "target/am-bench/after-$STAMP.csv" "target/am-bench/after-$STAMP.jsonl"
python3 docs/benchmarks/5e-5e/windows/compare_perf.py --samples 20 \
  "target/am-bench/before-$STAMP.csv" "target/am-bench/after-$STAMP.csv" "target/am-bench/ba-$STAMP.compare.csv"
```

この比較は「変更前→変更後」で、Todoist の増加がないこと、Notion・書き込み・コミットが同じこと（要求が減る段階は減る）を検査する。時間は `p50_ratio` 列を見る（要求数が変わらない段階で約 1.0、要求が減る段階で短縮）。Windows の時間とは比べない。

### 4.3 障害（完了済み 100 件、base と observed）

```sh
export CARGO_TARGET_DIR=target/am-bench/build AM_BENCH_FAULTS=100
for V in base observed; do
  AM_BENCH_VARIANT=$V AM_BENCH_OUT="target/am-bench/plat-faults-$V-$STAMP.jsonl" \
    cargo test --release --locked --offline --lib bench_faults -- --nocapture --test-threads=1
  python3 docs/benchmarks/5e-3/summarize_faults.py "target/am-bench/plat-faults-$V-$STAMP.csv" "target/am-bench/plat-faults-$V-$STAMP.jsonl"
done
unset AM_BENCH_FAULTS AM_BENCH_VARIANT AM_BENCH_OUT
```

- 100 件だけで測るので、`compare_faults.py`（100・1,000 の両方を要求する）は使えない。代わりに、`fault-results-base.csv`・`fault-results-observed.csv` の完了 100 件の行と、**周期数・書き込み数・保留・要求数が一致**することを比べる（`awk -F, '$2==100'` などで抽出）。ハーネスの安全検査（dry-run の書き込み 0、計画を超える書き込み 0、二重適用 0）は実行中に失敗として現れる。
- 1,000 件まで測る場合は `AM_BENCH_FAULTS=100,1000` にして `compare_faults.py OUT.csv docs/benchmarks/5e-3/fault-results.csv BASE.csv OBSERVED.csv` を使える（約 20 分ずつ）。

### 4.4 処理予算

4.3 の出力に `budget-*` が含まれる。`nobudget-*` は `AM_BENCH_ONLY=nobudget-` で別に測る。

```sh
AM_BENCH_FAULTS=100 AM_BENCH_VARIANT=base AM_BENCH_ONLY=nobudget- AM_BENCH_OUT="target/am-bench/plat-nobudget-$STAMP.jsonl" \
  cargo test --release --locked --offline --lib bench_faults -- --nocapture --test-threads=1
```

`budget_compare.py` は `budget-*` を **100 と 1,000 の両方**で要求する（期待するシナリオの欠落で失敗）。100 件だけの場合は、`budget-cycles.csv` の周期ごとの選択数・延期数が Windows の `budget/budget-cycles.csv`（完了 100 の行）と一致することを目で比べる。予算の保証範囲は件数だけで、どの候補が選ばれたかは通常の回帰（`budget_tests`）が確かめる。

### 4.5 期限

`deadline_tests`（§3）。時間の判定は緩く、失敗は保持した応答が期限を超えたことを意味する。

## 5. macOS 専用

- Python の試験は**合成試験だけ**。`tests/test_recurring_runner.py` は偽の CLI と偽の通知で `scripts/run-recurring-sync.py` を動かし、plist を読むだけで、**実際の LaunchAgent を起動・登録しない**（`launchctl` を呼ばない）。

```sh
python3 -m unittest discover -s tests -p 'test_recurring_runner.py' -v
```

- **実行しない**: `launchctl load`・`bootstrap`、`macos/install-operation-cli.sh`、`macos/io.assignment-manager.moodle-recurring.plist` の実際の登録、`notify-recurring-sync.sh` の実行（実通知）。
- Keychain、`webclass_browser::macos`、`#[ignore]` の実環境試験は、実 API・資格情報に触れるので**実行前に利用者の承認を得る**。
- Todoist 同期には定期実行の仕組みがまだない（Phase 4 以降）。

## 6. 完了の目安

- 両構成の全回帰が失敗 0、Clippy・fmt・`git diff --check` が成功。
- 非 Windows の合成サーバー経路と期限の試験が通る。
- 4.1 が 0 differences（要求数・書き込み数・コミット数が Windows と一致）。
- 4.2 の同機器の変更前後で、要求が減る条件が短縮し、変わらない条件が同等。
- 4.3・4.4 の障害・予算が Windows と同じ周期数・書き込み数で、ハーネスの安全検査に失敗がない。
- 結果は新しい記録（`docs/benchmarks/5e-5e/macos/`、`ubuntu/`）にまとめ、Windows の記録は変更しない。

## 7. macOS の結果を踏まえた Ubuntu の引き継ぎ（5E-5E-3 の後）

macOS の結果は [macos/README.md](macos/README.md)。Ubuntu では次を確認する（Ubuntu には、利用者の指示を受けてから接続する）。

1. **`flock`・子プロセス・FD 継承**: §3 の 1・2。macOS では `--test-threads=4` ×3 回で `Busy` 0 件だが、`FD_CLOEXEC` を直接検査する試験はない（観測のみ）。Ubuntu でも同じ反復をし、直接観測が可能か検討する（`/proc/<pid>/fd` が使える）。
2. **非 Windows の合成サーバー経路と EINVAL 対応**: `bench/server.rs` の `set_read_timeout` は `InvalidInput`（macOS の `EINVAL`）だけを許容し、それ以外は panic する。Linux で `deadline_tests`・`server_tests` を数回実行し、panic が出ないこと、**この分岐が使われたか**（使われなければ Linux では不要）を確認する。
3. **ピークメモリ**: macOS は `bench_run` が値を出した（異常サンプル 0）。Linux の測定方法（`/proc` など）で値が出ること、列の意味が Windows・macOS と同じことを確認する。
4. **全件確認の期限と要求予算**: `deadline_tests`（60 ケース＋待機 4 ケース）。macOS の最長は 1.208 秒、Windows は 1.22 秒。実測と許容幅（期限＋6 秒）を区別して報告する。
5. **要求数の比較**: §4.1（48 条件、`--cross-platform`、差 0 が目安）。Windows・macOS と同じ基準 CSV。
6. **同一機器の変更前後**: §4.2。**AC 電源・他の作業なし**で、変更前後を交互に 2 往復する（macOS はバッテリー駆動・メモリ圧下だった）。
7. **障害・処理予算**: 完了 100 件の `base`・`observed`。比較は `macos/platform_fault_compare.py`（Windows の行と全カウントを照合。`nobudget-*` は名前と件数を固定して別ファイルへ）、`compare_faults.py --completed 100`、`budget_compare.py --completed 100`（`budget_compare.py` へ渡す JSONL は 1 本。`nobudget-` 専用の実行を重ねて渡すと「二重に測定」で失敗する）。入力検査の自己試験: `macos/script_selftest.py`。
8. **件数の差**: Windows・macOS とも `cargo test -- --list` の一覧を保存し、OS ごとの差を `cfg` と突き合わせる（macOS の一覧: `macos/regression/test-list-macos-*.txt`。Windows の一覧は未保存で、macOS との 1 件単位の照合は未了）。
9. **macOS で未検証の項目（Ubuntu でも別途必要）**: 1,000 件の障害・処理予算、20 回の全 59 条件、ストレス 11 条件、遅延（往復 50〜300 ms）、Python ランナーの Notion 429・`RequestBlocked` の分類、実際の LaunchAgent・`launchctl`・通知・Keychain、実 API。Ubuntu に定期実行の仕組みを持ち込む場合は別工程。
