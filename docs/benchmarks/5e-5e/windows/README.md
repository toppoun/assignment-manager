# Phase 3E-5E-5E（5E-5E-1・5E-5E-2）最終安全性検証と Windows 性能再測定

最適化全体（5E-5A〜5E-5D）の**最終検証**。HEAD `89f7515` の上、**製品コードは変更していない**（追加・変更はテストコードと測定の記録だけ）。実 API、資格情報、`local/`、実 StateStore には触れていない。値はすべて合成サーバー（ループバック）による。

区分は性能計画（[TODOIST-PERFORMANCE-PLAN.md](../../../TODOIST-PERFORMANCE-PLAN.md) §0）と同じ: **[実測]**、**[導出]**（実測の式から計算）、**[仮定]**、**[未測定]**。

## 1. 結論

1. **実行期限（5E-5E-1）: 問題は見つからなかった** [実測]。Notion・Todoist の全読み取り 10 経路に、無応答・ヘッダー遅延・成功本文の分割送信・エラー本文の分割送信（429・503）・本文途中の切断を与えた 60 ケースすべてで、実行期限（1.2 秒）を超えて HTTP 処理は続かなかった（**最長 1.22 秒**。切断や Notion の 503 のように期限より早く終わったケースもある。クライアントの timeout は 30 秒）。期限の後に届いた要求は 0、リモートの変更要求は 0、DB は不変。不完全な確認は一度も成功扱いにならなかった（§2）。
2. **安全性の問題は見つからなかった** [実測]。59 条件・59 障害シナリオ（既存 42＋処理予算 9＋追加 8）の全段階で、dry-run の書き込み・コミット 0、確認済み計画を超える書き込み 0、二重適用 0、処理予算超過 0、安全上限超過時の書き込み 0、未解決の意図の不正な破棄 0（§8）。
3. **性能**: 5E-2 の 59 条件（146 段階）で、**Notion の要求数・書き込み数・コミット数・最終 DB の大きさは変わらず、Todoist の要求は 110,086 → 17,095（−84%）**、増えた段階は 0。完了済み 1,000 件の dry-run は p50 106 → 57 ms、5,000 件は 519 → 276 ms。要求数が変わらない段階の時間は基準（r2）の 1.08 倍（中央値）だが、同じ日に変更前の製品を測ると r2 の 1.10 倍で、**変更前後の差はない**（変更後／変更前 1.02）（§4）。
4. **遅延**: 休止が有効な周期は逐次の要求が 3 回で済み、往復 100 ms の完了済み 100 件の dry-run は 10.96 秒 → 0.92 秒 [実測]。ただし**完了の候補・未解決の意図・恒久的な保留のどれかがあると休止は無効**で、その周期は従来と同じ（往復 100 ms・完了済み 100 件で dry-run 11.1 秒、apply 22〜24 秒）。完了済み 1,000 件で 5 分間隔を超えるのは、往復 300 ms の休止なし dry-run（約 300 秒）[導出]（§7）。
5. **進行性の変化（意図したもの）**: 個別・祖先・セクションの 429 は読み取り全体を止める（5E-5B）。**429 が続く間は、無関係な書き込みも進まない**（`todoist-429-get-none` は 6 周期ずっと `blocked`、書き込み 0）。安全だが進行しない（§5）。
6. **測定上の事実**: 最初の通常規模の測定（run A）は、測定中に私の作業が重なって一部の条件が 2〜4 倍に伸びた（再現しなかった）。**正式な値は作業なしで取り直した run B**。run A は除外せず記録に残した（§4.2）。

## 2. 5E-5E-1 実行期限

### 2.1 方法

`bench/deadline_tests.rs`（6 件、通常の回帰に含まれる）。合成サーバー（`bench/server.rs`）に次の注入を加えた（テストコードだけ）。

| 注入 | 内容 |
| --- | --- |
| `header_ms` | ステータス行の前に待つ |
| `drip_ms` | 本文を 1 バイトずつ、この間隔で送る。成功（200）では**本物の応答**を送る。エラーでは長い本文を送る |
| `cut_after` | 本文の途中で切断する |
| 既存 `status: 0` + `hold_ms` | 無応答 |

全件確認（`observe_bounded`、期限 1.2 秒）を、**クライアントの timeout を 30 秒**にして実行した。分割送信は 200 ms 間隔なので、1 回の読み取りは timeout に達せず、**期限だけが総時間を止められる**。対象は Notion（本人確認・2 つのスキーマ・query）と Todoist（アカウント・プロジェクト・一覧・個別 GET・祖先・セクション）の 10 経路。

| 形 | ケース | 期限・再試行・待機 |
| --- | --- | --- |
| 無応答、ヘッダー遅延、成功本文の分割、エラー本文の分割（429・503）、本文途中の切断 | 10 経路 × 6 形 = 60 | Todoist の `Retry-After` 4 秒（残り時間より長い）、Notion の `Retry-After` 4 秒、送信間隔 5 秒（期限より長い）、予算 6 回と無応答の同時、の 4 ケース |

各ケースで確かめたこと: 総時間が期限＋6 秒未満、注入先に到達した（未到達は失敗）、返却の後 700 ms に新しい要求が届かない、書き込み要求 0、DB 不変、受理した要求数が報告の試行数以下、報告があれば `complete()` が偽で、停止の理由か未読・失敗の紐付けがある。共通の読み取りが失敗した場合は通常の Capture の失敗（`Err`）で、観測にならない。

時間の判定は意図して緩い（OS のスケジューリングの誤差で落ちない）。期限を超えて続く応答（保持 30 秒）があれば確実に落ちる。

### 2.2 結果 [実測]（[deadline-matrix.txt](deadline-matrix.txt)）

- 60 ケースの経過の**最長は 1.22 秒**で、期限（1.2 秒）を超えた分は実測で最大約 20 ms。**1.2〜1.22 秒かかったのは、期限で切られたケース**（無応答・ヘッダー遅延・成功本文の分割、Todoist の 503 の分割、Notion と Todoist の 429 の分割）。Notion の 503 は本文を読まずに即座に返る（7〜10 ms、3 回試行）。本文途中の切断は 0.5〜0.65 秒で終わるものが多く（`Transport`、再試行のあと失敗。個別 GET の切断だけは 1.2 秒まで再試行が続いた）。
- **待機と期限**: Retry-After 4 秒は待たずに 6〜11 ms で終了。送信間隔 5 秒は 2 回目を送らず `DeadlineExceeded`（要求 1）。予算 6 回＋無応答は予算の不足で `BudgetInsufficient`。いずれも 6〜11 ms。
- 共通の読み取りが期限に達した場合は `Err(…Timeout)`（Notion 本人確認など）または報告 `DeadlineExceeded`。個別 GET が期限に達した場合は、その紐付けが `ReadFailed`、残りが `NotRead`、停止の理由は `DeadlineExceeded`。**最後の 1 件の祖先が期限で切れた場合は停止の理由が出ない**（後続の要求が拒否されず `stop=None`）が、その紐付けは `ReadFailed` で、確認は不完全（`complete()` は偽）のまま。
- 観察（欠陥ではない）: Notion の成功本文が期限で切れると、エラーの種類は `Timeout` ではなく `Transport` になる（本文の読み取りの失敗を種類で分けていない）。どちらも再試行の対象で、総時間は同じく期限に収まる。ラベルの違いだけ。
- 5E-5B の最終レビューの懸念（細切れの本文が総時間を超える）は、**成功応答でも起きていない**。リクエスト単位の timeout（`min(client timeout, 期限の残り)`）が本文の読み取りまで含めて有効で、送信は `gate.admit()` の 1 か所だけである（既存の `each_client_has_a_single_send_point`）。

製品コードの修正は不要と判断した。

### 2.3 マトリクスと共通送信点の対応（最終レビューへの回答）

- **共通の送信点**: Todoist・Notion のクライアントは、HTTP を送る場所が各 1 か所（`http.execute(` が 1 回、`gate.admit()` が 1 回）で、`send_path_tests.rs` の `each_client_has_a_single_send_point` がソースの出現数を検査する（回帰）。`every_todoist_call_asks_the_gate_before_sending`・`every_notion_read_asks_the_gate_before_sending` は、閉じた門で全呼び出しがソケットに到達しないことを確かめる（回帰）。
- **マトリクスの 10 経路**は、全件確認が必ず通る読み取りの代表: Notion の本人確認・資産スキーマ・授業スキーマ・query、Todoist のアカウント・プロジェクト・一覧・個別 GET・祖先（個別 GET の別パス）・セクション。
- **直接入れなかった読み取り**（例: Notion の関連プロパティ `GET /v1/pages/{id}/properties/{property}`、ページ取得 `GET /v1/pages/{id}`）も、`NotionClient::read`（再試行ループ）→ `send_read` → 上の 1 か所の送信点を通り、同じ門・期限・timeout が掛かる（`reader.rs` の呼び出しは `self.read(..)` だけで、`http.execute` を直接呼ぶ箇所はない）。マトリクスの合成データでこれらの読み取りが発生したかは確認していない（直接は測っていない）。この根拠は**構造（コードと出現数の試験）による**もので、個別の実測ではない。
- **許容幅**: 試験の判定の上限「期限＋6 秒」は OS のスケジューリングで落ちないための許容幅で、実測の超過は最大でも約 20 ms（1.22 秒）。両者は別である。
- **送信の保証範囲**: 「返却の後 700 ms に新しい要求が届かない」は、**返却後に残った送信がないこと**の確認で、期限到達の時点以降に送信しなかったことの証明ではない（要求の到着時刻は記録していない）。期限の時点以降の送信禁止は、(a) `RequestGate::admit`/`pace` が現在時刻 ≥ 期限で拒否する（`request_gate.rs` の単体試験 `attempts_are_spaced_and_the_deadline_is_never_waited_past`）、(b) 期限 0 で要求が 0（`no_request_starts_after_the_deadline`）、(c) 受理した要求数 ≤ 門が許可した試行数（今回のマトリクス）、で担保する。到着時刻による直接の確認は今回していない。
- **承認ファイル**: 全件確認で承認ファイルが変わらないことは、CLI の `full_observation_reports_classes_without_a_hash_lock_or_write`（全機能版、ループバック）が、実行の前後で承認ファイルと DB のバイト列を比べて確かめる。期限試験（`deadline_tests`）は承認ファイルを扱わず、DB の不変だけを確かめる。

## 3. 測定環境 [実測]

| 項目 | 値 |
| --- | --- |
| 機器・OS | 5E-2 r2・5E-3 と同一機器。Windows 11 Home 10.0.26200、AMD Ryzen 7 9800X3D（16 論理 CPU） |
| 電源プラン | バランス（変更していない） |
| 開始時の CPU 使用率・空きメモリ | 7〜11%（Claude アプリなどが常駐）・約 8.5 GiB（r2 は 1〜9%・約 10.5 GiB） |
| rustc | 1.97.1、release、`--locked --offline`、seed 1、直列（`--test-threads=1`）、全回帰と測定は並行させていない |
| 変更前の製品 | `b22d4f0`（5E-5A の直前＝最適化前）を `git archive` で `D:/am-bench-work/before/` に書き出して別にビルド。作業ツリーとブランチは変更していない |
| 測定のビルド | run A（通常規模の最初）だけテストコードの追加前のバイナリ。それ以外は同じバイナリ（テストコードのみの差。`bench_run` の経路は同じ） |

r2 の測定日と今回では**環境差がある**（空きメモリ、常駐プロセス）。同日に変更前の製品で 14 条件（20 回）を測ると、その p50 は r2 の **1.04〜1.20 倍（中央値 1.10）**だった。したがって r2 との直接の時間比較には約 10% の環境差が含まれる。**変更の効果は、同日の変更前（`results-control-before.csv`）との比較で判断する**。

## 4. 5E-2 の 59 条件 [実測]

条件ファイルは変更していない（[normal.json](normal.json)・[stress.json](stress.json) は 5E-2 の写し、SHA-256 一致）。通常規模 48 条件は暖機 1・本測定 20、ストレス 11 条件は暖機 1・本測定 5。異常・無効サンプルは 0。**ストレスの 5 回は p95 を出さない**（CSV の p95 は空欄、p50・最大だけを使う）。

### 4.1 結果（[results-after.csv](results-after.csv)、[perf-compare.csv](perf-compare.csv)）

`compare_perf.py` は r2 との差を判定する。結果: 166 行（status 20 を含む）で**差 0**（Notion の要求数・書き込み数・コミット数・最終 DB の大きさの不一致なし、Todoist の増加なし）。status を除く 146 段階で Todoist の要求は 110,086 → 17,095、減った段階 90、同じ 56、増えた 0。Notion は 2,664 → 2,664。

| 条件（周期 0） | 段階 | Todoist 要求 | p50（r2 → 今回） | 最大（r2 → 今回） | ピークメモリ最大 |
| --- | --- | --- | --- | --- | --- |
| `b8-c100-h0` | dry-run | 103 → 3 | 17.5 → 14.4 ms | 19.3 → 33.9 | 13.2 → 13.2 MiB |
| `b8-c1000-h0` | dry-run | 1,003 → 3 | 105.9 → 56.9 ms | 106.9 → 65.0 | 22.0 → 20.3 |
| `b8-c1000-h0-update1` | apply | 2,008 → 8 | 239.8 → 135.2 ms | 250.0 → 156.9 | 25.1 → 22.2 |
| `b8-c5000-h0` | dry-run | 5,003 → 3 | 518.6 → 275.7 ms | 629.5 → 282.6 | 50.0 → 37.8 |
| `b8-c5000-h0-update1` | apply | 10,008 → 8 | 1,023.7 → 561.6 ms | 1,045.7 → 639.0 | 64.3 → 46.4 |
| `b4-createupdate-c100` | apply | 851 → 51 | 206.9 → 176.5 ms | 332.8 → 205.5 | 15.8 → 15.8 |
| `b4-mix6-c100` | apply | 884 → 884 | 219.0 → 249.9 ms | 305.6 → 300.5 | 16.1 → 16.1 |
| `b4-mix6-c1000` | apply | 8,084 → 8,084 | 915.4 → 1,024.8 ms | 934.8 → 1,061.4 | 27.2 → 27.3 |
| `b4-mix6-c1000`（周期 1） | dry-run | 1,005 → 3 | 107.3 → 60.9 ms | 109.3 → 73.7 | 22.2 → 20.2 |

- **完了の候補がある周期（`b4-mix6`）は休止が無効**なので、要求数は変わらず、確認が済んだ次の周期（周期 1）から 3 回になる。ここが残る負荷（§10）。
- 5,000 件の dry-run は、Todoist の 1 回の個別 GET が消えたあと、**Notion の query（55 要求、1 回 100 件）が支配的**になった。
- StateStore の容量（最終 DB）は 146 段階すべてで r2 と同じ。journal の観測下限（`journal_seen_max_bytes`）は、**apply の 29 段階で非ゼロ（最大 29,240 バイト）**、残りの段階は 0 で、**全 166 段階で r2 と一致**した（観測下限であって実際の最大値ではない）。ピークメモリは中央値で変わらず（最大 +1.9%）、大きい条件では減った（50 → 38 MiB）。

### 4.2 時間の比較と run A の扱い

- 要求数が変わらない 56 段階の p50 は r2 の 1.08 倍（中央値、範囲 0.87〜1.22）。同日の変更前の製品（14 条件 15 段階）との比は**変更後／変更前 1.02（0.94〜1.08）**で、差は環境による。
- 要求が減った 90 段階の p50 は r2 の 0.77 倍（中央値）。大きい条件ほど短縮し、1,000 件で約 0.54 倍、5,000 件で約 0.53 倍。
- **run A（`results-normal.csv`）**: 通常規模の最初の測定は、測定中に私が別の作業（ファイル作成と Python の集計）を行っていた。13 段階で p50 が run B の 1.3 倍を超え、`b3-notion1-c100` の dry-run は 96.1 ms（run B は 23.6 ms）。**合成サーバーの処理時間（server_busy）も 4〜5 倍になっており、CPU の競合による外れ値**と判断した。run B（他の作業なし）では再現しなかった。run A は削除せず `results-normal.csv` と生ログに残し、**正式な値は run B（`results-normal-b.csv` と `results-after.csv`）**とした。run A と B の p50 の差の中央値は 4%、上位 10% は 53% 以上。
- p95 は通常規模（20 回）で p50 の中央値 1.13 倍、最大 2.5 倍。5 回のストレスの p95 は示さない。
- 測定の制約は 5E-2 のままで、apply 全体の時間をロック保持時間とはみなさない。

## 5. 5E-3 の障害シナリオ [実測]

既存の 42 シナリオ＋5E-5C の処理予算 9＋追加 8 の **59 シナリオを完了済み 100・1,000 件**で、2 つの条件で測った。

| 条件 | 内容 | 生ログ |
| --- | --- | --- |
| `base` | 5E-3 と同じ条件。完了の候補が確定すると以後の周期は休止する | `5e5e-after-faults-base.jsonl`（678 段階） |
| `observed` | 恒久的に保留される候補を加え、**全周期で完了済みを観測する**。注入先に毎周期到達する | `5e5e-after-faults-observed.jsonl`（678 段階） |

`bench_faults` に環境変数 `AM_BENCH_VARIANT=base|observed` を加えた（テストコード）。[fault-results-base.csv](fault-results-base.csv)・[fault-results-observed.csv](fault-results-observed.csv)・比較 [fault-compare.csv](fault-compare.csv)（`compare_faults.py`。`count_check` 列は全行 `ok`。この列は書き込み数の大小と最終の未解決の意図だけを見る。安全条件の証明ではない（§9）。

### 5.1 5E-3 との差の区分（base、完了 100・1,000）

| 区分 | シナリオ | 差と理由 |
| --- | --- | --- |
| 変更なし | `semester-start`、`update-over-limit`、`complete-over-limit`、`contradiction-completed`、`get-candidate` | 全件が一致（候補が残り続けるので休止しない） |
| **休止の効果** | 上以外の 5E-3 のシナリオの多く（約 30） | 周期数・書き込み・保留は同じで、**Todoist の要求が K＋3 だけ減る**（完了済み K 件を最後の周期が読まなくなる。回復する 2 周期のものは約 2K 減る）。失敗応答も 30 → 27 のように、休止の周期の分だけ減る。**この周期は障害処理の検証に数えない** → 同じシナリオを `observed` で測り、毎周期の到達を確認した（`get-persistent-1` は base 27、observed 30） |
| **429 の打ち切り（5E-5B）** | `todoist-429-get-none`、`todoist-429-get-ra6`、`todoist-429-all-gets`、`todoist-429-several-ra1`、`notion-blocked` | 個別 GET の 429 が続くと読み取り全体が止まる。`get-none`・`get-ra6` は 6 周期ずっと `blocked`、書き込み 0（5E-3 は 2 周期で収束）。`all-gets` は 1,000 件で **Todoist 30,000 要求（旧は理論値）→ 実測 9,119**、収束は 3 周期後。`notion-blocked` は理由を読んで再試行しない（失敗応答 6 → 2） |
| **ローカル段階の分離（5E-5C）** | `revocation-and-update-limit` | 周期 0 でローカル段階が進み、新規書き込みは更新上限で止まり続ける（意図した停止。要求数は同じ） |
| 5E-3 に無い | 処理予算 9、追加 8、`nobudget-*` 4 | §6・§7 |

**旧理論値と新実測値**: 5E-3 は `todoist-429-all-gets` の完了 1,000 件を「約 30,000 要求・待機約 25 分」と**導出**して測定から外していた。今回は**実測**した。**どちらも「シナリオ全周期の Todoist 要求の合計」**（旧: 5E-3 の 100 件の実測 2,996 の 10 倍に当たる導出。新: 9,119）。新しい 9,119 の内訳は、**429 の 2 周期（dry-run だけ、各 6 要求。読み取りは 3 回で打ち切られる）＋回復後の通常の同期（周期 2 の dry-run 1,006 と apply 8,098 ＝書き込み 6 件で、休止なしの個別 GET が残る）＋確認の周期 3（3 要求）**で、429 の期間は合計 12 要求にすぎない。したがって「30,000 → 9,119」は、429 の期間の打ち切り（5E-5B）と回復後の通常の同期（実際の仕事）を合わせた全体の差で、**429 の取り扱いだけで 70% 減ったという意味ではない**（旧の 30,000 は導出で、周期ごとの内訳は測っていない）。最長の段階は 1.0 秒。旧実装の大規模条件は再測定していない。

### 5.2 `observed` の到達の確認

`observed` では、注入先に到達した（失敗応答が 1 以上）のに、結果が `base` と違うのは休止の有無による次の差だけだった。

| シナリオ（1,000 件） | Todoist 要求（5E-3 / base / observed） | 失敗応答 | 注 |
| --- | --- | --- | --- |
| `get-persistent-1` | 10,130 / 9,125 / 10,140 | 30 / 27 / 30 | 毎周期の到達 |
| `get-persistent-10` | 10,310 / 9,287 / 10,320 | 300 / 270 / 300 | 最大の段階 13.1 秒（失敗 10 件×3 試行×周期） |
| `read-timeout-persistent` | 10,130 / 9,125 / 10,140 | 30 / 27 / 30 | 最大の段階 9.7 秒（timeout 300 ms） |
| `get-recovers`、`get-mixed-404-moved` | 11,136 / 9,128 / 11,147 ほか | 同上 | 同上 |

HTTP の注入がないシナリオ（上限・ローカル段階・予算・未解決の意図・矛盾）は失敗応答 0 が正しい（応答の差し替えの `contradiction-*` は保留の件数で確認）。**未到達を成功に数えたシナリオはない**（`fault_tests` の `reached` が到達 0 を失敗にする）。

## 6. 追加の障害測定 [実測]（完了 100・1,000、base・observed）

障害の経路ごとの代表条件を 8 つ追加した（`bench/faults.rs`。通常の回帰に `fault_tests` の 6 件を追加）。

| シナリオ | 注入 | 結果（1,000 件、base。observed も同じ周期・書き込み） |
| --- | --- | --- |
| `ancestor-429` | 完了の祖先の 1 つの GET が 429（継続） | **毎周期 `dry-run` が `blocked`（`Todoist(RateLimited)`）、書き込み 0、収束しない**（6 周期）。Todoist 6,054 要求 |
| `ancestor-503` | 同、503（継続） | その候補だけ `UnverifiedStructure` で保留、**他の 5 件を適用**、2 周期で収束 |
| `section-429` | 完了候補のセクションが 429（継続） | `ancestor-429` と同じ（`blocked`、書き込み 0、6 周期） |
| `section-503` | 同、503 | 候補を保留、他の 5 件を適用、2 周期 |
| `write-429-first` | 最初の書き込みが 429 | `apply` は `OperationNeedsRecovery`（結果不明）。**復旧が同じ UUID で再送し 6 件適用**、5 周期で収束、二重適用 0 |
| `write-429-mid` | 3 件目の書き込みが 429 | 同上（先の 2 件は確定、残りは復旧後） |
| `write-precheck-429` | 2 件目の書き込みの直前の確認が 429 | **1 件適用して `partial`、残り 5 件は `not_executed`**、4 周期で収束 |
| `write-readback-503` | 書き込み後の読み戻しが失敗 | 未解決の意図が残り `OperationNeedsRecovery`、復旧が確定、5 周期で収束、意図 0 |

既存シナリオで同じ区分を扱った: 結果不明の復旧（`write-lost-*`、`unresolved-3`）、Notion の `public_api_request_blocked`（`notion-blocked`）、観測の矛盾（`contradiction-*`）。**矛盾の診断**（`detail_conflicts` の出力）は、`contradiction_tests` の通常の回帰が `kind` と保留の維持を確かめる（時間の測定の対象外）。測定の 3 つの `contradiction-*` で、保留は `held`（`UnverifiedStructure` など）のまま、書き込みは矛盾していない分だけだった。

追加シナリオの要点: **祖先・セクションの 429 は全体を止める**（意図した仕様）。5xx は紐付け単位の保留で、他は進む。この差は §1 の 5 のとおり、運用上は 429 の長期化に弱い。

## 7. 通信遅延 [実測＋導出]

5E-3 の 15 条件（往復 50・100・300 ms、2 回、暖機なし）を再測定し、**休止が無効になる 3 状態**（恒久的な保留 `hold`、完了の候補 `todoist1`、未解決の意図 `unres1`、完了済み 100）を 9 条件追加した。変更前の値は、5E-3 の記録と、同日の変更前の製品（`b22d4f0`、`todoist1`・`unres1` の 6 条件）。`hold` は変更前のハーネスが未対応なので変更前の値はない（休止のない従来の周期と同じ要求数 104）。[latency-compare.csv](latency-compare.csv)。

| 状態（完了済み 100） | 往復 | dry-run（変更前 → 今回） | apply（同） |
| --- | --- | --- | --- |
| 休止（更新 1 件、周期 0 の dry-run） | 50 / 100 / 300 ms | 5.51 → 0.47 / 10.96 → 0.92 / 32.76 → 2.72 秒 | 11.2 → 1.07 / 22.2 → 2.07 / 66.2 → 6.08 秒 |
| 休止（変更なし、50 件・授業 10） | 同 | 5.51 → 0.47 / 10.96 → 0.92 / 32.76 → 2.72 秒 | — |
| 完了の候補あり（Todoist 1 件、周期 0） | 同 | 5.57 → 5.57 / 11.09 → 11.08 / 33.08 → 33.07 秒 | 12.1 → 12.1 / 24.1 → 24.1 / 71.9 → 71.9 秒 |
| 完了の候補あり（確定した次の周期 1） | 同 | 5.57 → **0.47** / 11.09 → **0.92** / 33.08 → **2.72** 秒 | — |
| 恒久的な保留（休止しない、`hold`） | 同 | — → 5.56 / 11.08 / 33.08 秒 | — |
| 未解決の意図の復旧（周期 0） | 同 | 5.57 → 5.57 / 11.09 → 11.07 / 33.08 → 33.08 秒 | 11.3 → 11.2 / 22.4 → 22.4 / 66.8 → 66.8 秒 |
| 混在 6 件（候補あり） | 同 | 5.66 → 5.66 / 11.26 → 11.27 秒 | 48.4 → 48.4 / 96.2 → 96.3 秒 |

- **時間は「逐次の要求数 × 往復時間」で説明できる**（誤差 1% 未満、5E-3 と同じ）。休止が無効の周期は変わらない（候補・意図・保留がある間）。有効な周期は要求 3 回＋Notion 数回で、完了済みの件数に依存しない。
- **完了済み 1,000 件（50 ms、2 回、[latency-results-1000.csv](latency-results-1000.csv)）**: 休止の周期は dry-run 1.0 秒・apply（更新 1）2.1 秒（5E-3 の旧: 51.4 秒）。**休止なし（`hold`）の dry-run は 51.6 秒、完了の候補ありの apply は 104.3 秒**（要求 2,021、うち確定後の周期 1 は 1.0 秒）。
- 5 分間隔との関係（完了済み 1,000 件、往復 100 ms・300 ms は [導出]、**未測定**）: 休止なしの dry-run は要求 1,004 → 約 100 秒・約 300 秒、完了の候補を持つ apply は要求 2,021 → 約 202 秒・約 606 秒。休止の周期は約 1.8 秒・約 5.4 秒。**往復 300 ms の休止なしは 5 分間隔に収まらない**。長時間になるため、100・300 ms の 1,000 件は代表条件（50 ms）だけ実測し、残りは要求数の式で導出した。5,000 件の遅延は未測定。

## 8. 処理予算 [実測]

5E-5C の条件を維持し、**同じ作業を予算なし（`nobudget-*`、追加）と予算あり**で測った（完了 100・1,000 件）。`budget_compare.py` が周期ごとの記録（[budget/budget-cycles.csv](budget/budget-cycles.csv)、96 周期）と合計（[budget/budget-totals.csv](budget/budget-totals.csv)）を作る。**予算超過 0、選択を超えた適用 0、二重適用 0、未解決の意図 0**（スクリプトが判定。問題 0）。

| シナリオ（完了 1,000） | 予算 | 周期 | 適用 | 総 Todoist 要求（Todoist のみ） | 最大 1 回の apply の要求（**Notion＋Todoist の合計**、括弧は書き込み数） | 最大の段階 |
| --- | --- | ---: | ---: | ---: | --- | ---: |
| 予算なし `nobudget-semester-start`（作成 60） | なし | 2 | 65 | 70,703 | 70,788（65） | 10.4 秒 |
| `budget-semester-start` | 作成 20 | 4 | 65 | **29,201** | **28,008（25）** | **4.0 秒** |
| 予算なし `nobudget-update-8` | なし | 2 | 12 | 15,161 | 14,398（12） | 1.8 秒 |
| `budget-update-8` | 更新 3 | 4 | 12 | 10,153 | 9,273（7） | 1.3 秒 |
| 予算なし `nobudget-complete-6` | なし | 2 | 10 | 13,239 | 12,464（10） | 1.7 秒 |
| `budget-complete-6` | Todoist 完了 2 | 4 | 10 | 17,275 | 8,280（6） | 1.4 秒 |
| 予算なし `nobudget-mix` | なし | 2 | 11 | 14,220 | 13,455（11） | 2.2 秒 |
| `budget-mix` | 各 1 | 4 | 11 | 20,249 | 6,193（4） | 0.9 秒 |
| `budget-revocation-and-update` | 更新 2 | 5 | 9 | 11,146 | 8,248（6） | 1.1 秒 |
| `budget-over-limit`（作成 60、上限 20、予算 20） | 作成 20 | 3 | **0** | 6,036 | 1,022（0） | 0.15 秒 |
| `budget-external-change` / `budget-429-mid-apply` / `budget-write-lost` | 各種 | 5 / 5 / 6 | 8 / 8 / 8 | 17,156 / 16,154 / 19,175 | 5,155（4） | 0.6〜0.7 秒 |

- 周期ごとの選択（`budget-semester-start`、1,000 件）: 候補 65（作成 60 ほか）→ 周期 0 に 25（作成 20）、40 延期 → 周期 1 に 20、延期 20 → 周期 2 に 20、延期 0 → 周期 3 `unchanged`。作成は各周期 20 件で予算を超えない。候補 65 件（作成 60・更新 2・Todoist 完了 2・Notion 完了 1）がすべて適用され、うち**作成は 60 件**（紐付け 1,025 → 1,085）。二重作成 0。
- **予算は総要求数を減らす機能ではなく、1 回の処理量を制限する機能**。1 回の apply の要求・時間の最大は、予算ありのほうが小さい（作成 60: 70,788 → 28,008 要求、10.4 → 4.0 秒、`mix`: 13,455 → 6,193）。総要求数は作業の内容で**増えも減りもする**: 周期が増えて候補が残る間は休止が無効なので総数は増える（`complete-6`: 13,239 → 17,275、`mix`: 14,220 → 20,249）。一方、後の周期が休止に戻るなら減る（`semester-start`: 70,703 → 29,201。作成だけの周期は完了の候補がなく休止、`update-8` も同様）。**「予算で要求が減る」とは言えない**。
- 安全上限を超える場合は、予算があっても書き込み 0（`budget-over-limit`、周期 3 回とも `Limits`、意図した停止）。適用途中の外部変更・429・結果不明の復旧でも、予算の分を超えた適用・延期の追加実行は 0。
- 旧実装（5E-5C 前）の大規模条件は再測定していない。5E-5C の記録は完了 100 件の周期の進行性だけだった。

## 9. 維持する安全条件の検証結果

根拠の種類を区別する。**(測) 測定基盤の検査**: 測定の各段階で `Session::step`・`expect.rs` が実行して失敗にする検査と、集計スクリプトの判定（今回の測定で実際に走った）。**(回) 通常の回帰試験**: 測定せずに `cargo test` が毎回確かめる試験（今回の全回帰で成功）。**集計スクリプトの `safety: ok` は、書き込み数の大小と未解決の意図の残存だけの判定で、全安全条件の証明ではない**（§12）。

| 条件 | 結果 | 根拠 |
| --- | --- | --- |
| dry-run・全件確認の変更要求 0 | 達成 | (測) 全 dry-run 段階で書き込み到達 0・コミット 0（`Session::step`、63 シナリオ・1,380 段階）。(回) 期限試験（書き込み 0・DB 不変）、CLI の `full_observation_reports_classes_without_a_hash_lock_or_write`（全機能版。書き込み要求 0、ロックなし、DB と**承認ファイルが不変**） |
| 承認範囲外の書き込み 0 | 達成 | (測) apply の書き込み到達 ≤ 確認済み計画の書き込み数（全段階。超過 0）。種類ごとの内訳は測定基盤では見ず、(回) `bench/budget_tests.rs`・`full_tests.rs` が操作対象まで確かめる |
| 二重適用 0 | 達成 | (測) 全シナリオで `assert_applied_once` と複製の検査。復旧の同じ UUID の再送 2 件（`write-lost-after-apply` の 100・1,000 件）は受領記録で返り、適用されていない |
| 処理予算超過 0、Deferred の追加実行 0 | 達成 | (測) `budget_compare.py`（96 周期、種類ごとの選択数が予算以下・適用数が選択数以下という**件数**の検査）。(回) `budget_tests` 23 件が、どの候補が選ばれ延期されたか（ページ ID 順、固定した選択、補充なし）まで確かめる |
| 安全上限超過時の書き込み 0 | 達成 | `update-over-limit`・`complete-over-limit`・`semester-start`・`budget-over-limit` が全周期 `Limits`、書き込み 0（100・1,000 件、base・observed）(測)。(回) `bench/model_tests.rs`・`budget_tests.rs` |
| 不正な基準更新・所有権変更 0、旧ハッシュ・旧承認の拒否 | (回) のみ | 計画ハッシュ v5・v6 の拒否、旧承認の `stale`（`cli/todoist/tests`、`tests/cli.rs`）。今回の測定は計画を変えていない |
| 未解決の意図の不正な破棄 0 | 達成 | 結果不明の 4 シナリオ（`write-lost-*`、`write-429-*`、`write-readback-503`、`unresolved-3`）はすべて復旧で確定し、最終の未解決 0(測) 最終の未解決 0 は `fault-compare.csv` と `budget_compare.py` の判定。保存内容・UUID・再送期限は (回) `fault_tests`・5A〜5C の試験で確認。残存を失敗とみなさず、保存内容と復旧を検証 |
| 観測矛盾の保護範囲 | 維持 | `contradiction-*` の保留・書き込みの範囲は 5E-3 と同じ（`contradiction-completed` は 5E-3 と全件一致） |

期待に反する結果を集計から除外していない。唯一の外れ値は run A（§4.2）で、測定基盤（私の作業との競合）が原因で、製品の問題ではないと判断した。安全性の問題は確認されなかった。

## 10. 残るボトルネック

1. **休止が無効な周期の O(K)**（完了済み K 件）: 完了の候補・未解決の意図・恒久的な保留がある間は、各 Capture が K 回の個別 GET をする。apply は書き込み W 件で W＋2 回 Capture するので **O(W×K)**（`b4-mix6-c1000` の apply は Todoist 8,084 要求、1.0 秒。往復 100 ms なら理論上 800 秒超）。
2. **Notion の query**: 5,000 件で 55 要求、合成サーバーの上で約 280 ms。製品は 350 ms の送信間隔があるので、1 Capture に約 19 秒 [導出]。apply は W＋2 回 Capture する。
3. **429 の長期化に弱い**: 祖先・セクション・個別の 429 が続くと全体が止まる（§1 の 5）。
4. 5E-5C 以前から残る: 毎周期の所有ラベルの取り消しによる延期、継続する矛盾の全完了候補の保留（診断は 5E-5D で表示）。

## 11. 未測定・残存リスク

- **未測定**: 往復 100・300 ms の完了済み 1,000 件・5,000 件（導出のみ）、完了済み 5,000 件の障害シナリオ、旧実装の大規模条件の再測定、Notion の 350 ms の送信間隔を含む時間（合成サーバーは 0）、実 API の応答時間。
- **旧ハッシュ・承認**の旧版バイナリでの確認は、5E-5C と同じく単体試験で代替。
- 今回の経過時間はループバックの合成サーバーの値で、製品の実時間の予測ではない。異なる機器間の絶対時間は比較しない。
- 測定のハーネスの追加（`header_ms`・`drip_ms`・`cut_after`、`AM_BENCH_VARIANT`、追加シナリオ）は、製品の挙動を変えない。変更前の製品でのハーネス（`b22d4f0`）は `hold` と一部の DB の大きさ（`todoist1`・`unres1` で 364,544 と 360,448 バイト、ハーネスの版の差）が違う。

## 12. 成果物と再現

| ファイル | 内容 |
| --- | --- |
| `normal.json`、`stress.json` | 5E-2 の 59 条件（写し、変更なし） |
| `latency.json`、`latency-1000.json`、`latency-before.json` | 遅延の 24 条件、1,000 件の追加 3 条件、変更前の製品の 6 条件 |
| `control.json` | 同日の変更前の製品の 14 条件（時間の対照） |
| `results-after.csv` | **59 条件の正式な値**（run B＋ストレス）。`results-normal.csv` は run A、`results-normal-b.csv` は run B、`results-stress.csv`、`results-control-before.csv` |
| `perf-compare.csv` | r2 との段階ごとの比較（`compare_perf.py`） |
| `fault-results-base.csv`、`fault-results-observed.csv`、`fault-compare.csv` | 障害シナリオ（`compare_faults.py`） |
| `budget/` | 処理予算の周期ごとの記録と合計（`budget_compare.py`） |
| `latency-results-after.csv`、`latency-results-before.csv`、`latency-compare.csv`、`latency-results-1000.csv` | 遅延 |
| `deadline-matrix.txt` | 期限の試験の出力 |
| `compare_perf.py`、`compare_faults.py`、`budget_compare.py` | 集計（5E-2 の `summarize.py`、5E-3 の `summarize_faults.py` も使う）。最終レビュー後に、行の重複・期待する条件の欠落・無効サンプル・試行数の検査を加えた（各スクリプトの docstring） |
| `extract_baseline.py`、`baseline-normal48.csv`、`baseline-stress11.csv`、`baseline-control14.csv` | 別の OS の比較基準。`results-after.csv` から 48 条件（通常規模）・11 条件（ストレス）・14 条件（対照）を抽出（要求数・書き込み数・コミット数の基準。**時間は Windows のもので、他の機器とは比べない**） |

最終レビューの後に、既存の入力から `perf-compare.csv`・`budget/` を再生成し、**バイト単位で一致**を確認した。`fault-compare.csv` は、列名を `safety` から `count_check` に変えた（意味を「件数の検査」に限るため）ことだけが違う（他の列と 118 行は一致。ほかの CSV は変更していない）。

生ログ（Git 対象外）は `target/am-bench/5e5e-*.jsonl`（`cargo clean` で消える）。**写しを `D:/am-bench-archive/5e-5e/` に置いた**（新しいディレクトリ、`SHA256SUMS` 付き。既存の `5e-2`・`5e-3` と r1・r2 の生ログは変更していない）。この場所は個人の機器に依存する。

```powershell
# 59 条件（run B と同じ。ほかの作業をしない）
$env:CARGO_TARGET_DIR = 'target/am-bench/build'
$env:AM_BENCH = 'docs/benchmarks/5e-5e/windows/normal.json'; $env:AM_BENCH_SAMPLES = '20'; $env:AM_BENCH_WARMUP = '1'
$env:AM_BENCH_OUT = 'target/am-bench/5e5e-after-normal-b.jsonl'
cargo test --release --locked --offline --lib bench_run -- --nocapture --test-threads=1
# ストレスは stress.json、AM_BENCH_SAMPLES=5
python docs/benchmarks/5e-2/summarize.py OUT.csv target/am-bench/5e5e-after-normal-b.jsonl target/am-bench/5e5e-after-stress.jsonl
python docs/benchmarks/5e-5e/windows/compare_perf.py docs/benchmarks/5e-2/results-r2.csv OUT.csv COMPARE.csv

# 障害（base と observed、約 20 分ずつ）
$env:AM_BENCH_FAULTS = '100,1000'; $env:AM_BENCH_VARIANT = 'observed'; $env:AM_BENCH_OUT = 'target/am-bench/5e5e-after-faults-observed.jsonl'
cargo test --release --locked --offline --lib bench_faults -- --nocapture --test-threads=1
python docs/benchmarks/5e-3/summarize_faults.py OUT.csv target/am-bench/5e5e-after-faults-observed.jsonl
python docs/benchmarks/5e-5e/windows/compare_faults.py COMPARE.csv docs/benchmarks/5e-3/fault-results.csv BASE.csv OBSERVED.csv
python docs/benchmarks/5e-5e/windows/budget_compare.py OUTDIR target/am-bench/5e5e-after-faults-base.jsonl target/am-bench/5e5e-after-nobudget.jsonl

# 期限
cargo test --locked --offline --lib deadline_tests -- --nocapture --test-threads=2
```

macOS・Ubuntu への引き継ぎ: [../NEXT-PLATFORMS.md](../NEXT-PLATFORMS.md)。
