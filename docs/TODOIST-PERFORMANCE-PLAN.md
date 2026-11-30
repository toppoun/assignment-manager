# Todoist 同期の性能・API 消費量調査と計画（Phase 3E-5E）

Phase 3E-5E-0（現状調査と計画、承認済み）と 5E-1（ベンチマーク基盤）の記録。指示上の呼称は 5E-0・5E-1。どちらも製品コードは変更していない。5E-1 はテストコードを追加した。調査基準は `331582e04c8c03a19fe1dc678c39d611852029ed`（2026-11-30、Windows 11）。実 API、資格情報、`local/`、実 StateStore には触れていない。5E-1 では公開の公式文書だけを参照した（§10）。

## 0. 値の区分と要点

| 区分 | 意味 |
| --- | --- |
| **[実測]** | 今回実行した合成試験または合成データで得た値 |
| **[導出]** | コードを読んで導いた値・挙動。専用の試験はない |
| **[仮定]** | 件数・遅延・運用方法を仮に置いた試算 |
| **[未確認]** | 外部仕様や実環境の確認が必要 |

主な結果:

1. 全体取得（以下 **Capture**）のたびに、完了済みと消失した紐付けを 1 件ずつ `GET /api/v1/tasks/{id}` する。紐付けを削除する機構はないので、この件数は減らない [導出]。
2. 適用は書き込み 1 件ごとに Capture をやり直す。要求数はおおよそ「(書き込み件数 + 定数) × (定数 + 完了済み件数)」になる [導出、一部実測]。
3. Todoist の個別 GET の失敗（429 を含む）は Capture を中断せず、その課題を保留にして次の GET を続ける。流量制限中に要求が最大 3 倍に増え得る [1 件の 429 で再試行と保留を実測。多数件への増幅は導出]。
4. 件数上限の超過は、リモートに書かないローカル更新も含めて全体を止める。候補は自動では減らないので、定期実行だけでは解消しない [実測: 取り消しを含む超過で 3 周とも停止]。
5. 公式文書の Todoist の制限は Sync の要求についてだけで、個別 GET などの制限は記載がない。5 分間隔の可否はまだ判断できない [未確認]（§10）。
6. 設計にあった矛盾時の「回数制限付きの再取得」は実装されていなかった。現行の保留・停止を正式な仕様として採用し、設計文書を直した（§11）。

定期実行の仕組みは Todoist 同期にはまだ存在しない（`src/cli/recurring.rs` は Todoist を扱わない）。5 分周期の試算はすべて [仮定] を含む。

## 1. API 呼び出し経路

### 1.1 入口から送信まで

```text
src/main.rs → cli::todoist::run_cli → run → run_action        （src/cli/todoist.rs）
  dry-run : preview_integrated → preview_at → Capture::read
  apply   : [to_notion 有効時] preview_integrated（追加の Capture）
            → apply_integrated_reviewed → apply_reviewed_at     （integrated/execution.rs）
               → Capture::read（Writer lock 下）
               → Recovery: run_recovery / LocalState: apply_local / NewWrites: apply_writes
  Capture::read                                                （integrated/execution/preview.rs）
     → NotionClient::verify_workspace_bot
     → apply::Observation::read → TodoistClient::account / project
                                → NotionClient::read_assignment_snapshot_with_parent
                                → TodoistClient::active_tasks
     → read_identity（Writer があれば verify_identity）
     → TodoistClient::task_detail（条件を満たす紐付けごと）
送信: NotionClient::read / execute_with_status、TodoistClient::read / send_body → reqwest（blocking、逐次）
```

### 1.2 エンドポイント

| サービス | メソッド・パス | 目的 | 発生条件 |
| --- | --- | --- | --- |
| Notion | `GET /v1/users/me` | Reader・Writer の主体確認 | Capture ごと。Writer を渡した Capture は Writer 分が +1。Writer の観測ごとに +1 |
| Notion | `GET /v1/data_sources/{id}` | スキーマ・親の確認 | Capture ごとに 2（課題・授業）。完了の単票観測は 1 |
| Notion | `POST /v1/data_sources/{id}/query` | 課題・授業の全件取得（100 件ごと） | Capture ごと。授業の query は、授業の関連がある課題が 1 件でもある場合だけ |
| Notion | `GET /v1/pages/{id}/properties/{property}` | 切り詰められた授業の関連の全件取得 | 関連が `has_more` の課題ごと |
| Notion | `GET /v1/pages/{id}` | 単票の状態確認 | 完了の適用・復旧の観測 |
| Notion | `PATCH /v1/pages/{id}` | 状態を完了にする | Todoist → Notion の完了 |
| Todoist | `POST /api/v1/sync`（`sync_token=*`、`resource_types=["user"]`） | アカウント確認 | Capture・単票観測ごとに 1 |
| Todoist | `GET /api/v1/projects/{id}` | プロジェクトの適格性 | 同上 |
| Todoist | `GET /api/v1/tasks?project_id=…&limit=200` | アクティブ一覧 | 同上、ページ数分 |
| Todoist | `GET /api/v1/tasks/{id}` | 個別状態、祖先、書き込み後の読み戻し | 下記 |
| Todoist | `GET /api/v1/sections/{id}` | セクションの確認 | 完了候補・完了復旧でセクションがある場合 |
| Todoist | `POST /api/v1/sync`（`commands`） | `item_add`・`item_update`・`item_complete` | 書き込み 1 件ごとに 1 コマンド |

完了履歴 API（`completed/by_completion_date`）は CLI の同期では使わない（`history: None`）。

### 1.3 個別 GET の条件（`bound_todoist_reads`、`integrated.rs`）

紐付けごとに、次のどれかに当たると個別 GET する [導出]。

| 条件 | 長期運用での該当 |
| --- | --- |
| アクティブ一覧にない | 完了済み、削除、移動した紐付けすべて |
| 完了基準がない | 作成直後、v1 から移行した紐付け |
| 基準が完了、または Notion が完了 | 完了済みの紐付けすべて |
| 未解決意図がある | 紐付けのある意図 |
| Notion の状態が不明（ページが一覧にない等）、または一覧の行が矛盾 | Notion 側で削除・移動・アーカイブした課題の紐付け |

未完了の基準があり、両側が未完了でアクティブ一覧に見える紐付けは GET しない。

追加の読み取り:

- **祖先**: 完了した完了候補・完了復旧で非繰り返しの場合、アクティブ一覧にない祖先を 1 件ずつ GET（1 タスク 50 件まで）。同じ Capture 内では結果を共有する。
- **セクション**: 完了候補・完了復旧ごとに GET（同じセクションでも共有しない）。

整合して完了した紐付け（基準・Notion・Todoist がすべて完了）は `Unchanged` になる。404（削除）や Notion ページの消失は**恒久的な `Held`** になり、GET も毎回続く。`Held` が 1 件でもあると、書き込みのない apply は終了コード 6、書き込みのある apply は終了コード 3 になる。

### 1.4 操作前の再照合、書き込み後の読み戻し、CLI の追加取得

| 経路 | 挙動 |
| --- | --- |
| apply 全般 | Writer lock 下で Capture し、ハッシュを照合 |
| 新規書き込み | **各書き込みの直前**に Capture。作成を含む場合は最後にもう 1 回（基準の初期化） |
| 作成・更新 | 送信後に `GET /api/v1/tasks/{id}` で読み戻し |
| 完了（両方向） | 単票観測 → 意図の保存 → 再観測 → 送信 → 読み戻し観測（観測 3 回） |
| 復旧 | メタデータは送信・読み戻しの直前に Capture を再実行。完了は観測を 2〜3 回。1 回の実行で最大 1 件 |
| `local_state` | HTTP は最初の Capture だけ。隔離中は処理する行ごとに Capture |
| CLI: dry-run | Writer が必要な計画なら、Writer を付けて**2 回目の Capture** |
| CLI: apply・recover | `directions.to_notion` が有効なら、**変更がなくても**適用前に Capture を 1 回追加（Writer の要否判定） |

### 1.5 リトライ、バックオフ、キャッシュ、重複

| 項目 | Todoist | Notion |
| --- | --- | --- |
| 読み取りの試行 | 最大 3 回 | 最大 3 回 |
| 待機 | 50 ms・100 ms と `Retry-After` の大きい方。5 秒超なら待たずに失敗 | 250 ms × 2^n ＋ジッタと `Retry-After`。60 秒超なら失敗 |
| 時間の上限 | 接続 4 秒、1 要求 15 秒、1 論理読み取り 30 秒（一覧はページ全体で共有） | 接続 4 秒、1 要求 12 秒 |
| 書き込みの再試行 | しない | しない |
| 流量調整 | なし | 同じクライアント内で送信開始を 350 ms 以上空ける。429・529 の待機はクライアント内の後続要求にも適用 |
| 429 の持ち越し | プロセスをまたがない | プロセスをまたがない |

- 一覧・スキーマ・主体・プロジェクトのキャッシュは **Capture をまたがない**。キャッシュは同じ Capture 内の個別 GET の結果だけ。
- 重複: Capture ごとの `users/me`・アカウント・プロジェクト・データソース 2 件・授業の query。未解決の完了意図があると、共有取得のほかに意図ごとの単票観測（アカウント・プロジェクト・一覧・個別・Notion）が**毎回の Capture に**加わる。
- Reader と Completion Writer は別のクライアントで、350 ms の間隔はそれぞれに数える。
- CLI の出力は、流量制限を `notion_read_failed`・`todoist_read_failed` にまとめる。要求数も出力しない。定期実行側が 429 を判別して間隔を空ける手段は、現在の出力にはない。

### 1.6 Todoist の個別 GET が失敗した場合 [導出]

`Capture::read` が中断するのは `Unauthorized` だけである。429・タイムアウト・5xx・403 は、その紐付けの観測失敗（`Held`）として計画に入り、次の紐付けの GET を続ける。

- 流量制限中は、`Retry-After` が 5 秒以下なら紐付けごとに最大 3 回、超えるなら 1 回の要求を、残り全件に送り続ける。
- dry-run は終了コード 0 のまま、保留を含む別のハッシュになる。apply 側だけで失敗すると `plan_hash_mismatch`、書き込みの途中なら `plan_changed`（部分適用）になる。
- 紐付けが多いほど、dry-run と apply の Capture が完全に一致する確率が下がる。
- 実行全体の時間上限はない。全件がタイムアウトする最悪値は、個別 GET 1 件につき最大 30 秒 × 件数で、その間 apply は Writer lock を保持する。
- 安全側（書き込まない）の挙動で、データの整合性は壊さない。

Notion の失敗と、アカウント・プロジェクト・一覧の失敗は Capture 全体の失敗になる。

## 2. API 消費量モデル

### 2.1 変数

| 記号 | 内容 |
| --- | --- |
| N | Notion の課題データソースの全ページ数（完了済み・手動課題を含む。絞り込みなし） |
| C | 授業ページ数 |
| T | Todoist プロジェクトのアクティブタスク数（手動タスクを含む） |
| K | 個別 GET が必要な紐付け数 ＝ 完了済み ∪ 消失・対象外 ∪ 基準なし ∪ 完了・再開の候補 ∪ 未解決意図 |
| R | 授業の関連が切り詰められた課題の追加要求数 |
| S, H | セクション GET、一覧外の祖先 GET |
| I | 未解決の完了意図（観測が必要なもの） |
| c, u, ct, cn | 作成・更新・Todoist 完了・Notion 完了の件数、W はその合計 |

ページ数: `P_a = max(1, ceil(N/100))`、`P_c = max(1, ceil(C/100))`、`A = max(1, ceil(T/200))`。**0 件でも一覧は 1 回要求する**ので `ceil` だけでは表せない。ただし授業の query は、授業の関連がある課題が 1 件もなければ送らず、`P_c = 0` になる（授業ページが存在しても同じ）。

上限（コード定数）: Notion の一覧は合計 10,000 件に達すると失敗するので、**課題データソースは 9,999 ページが限度**。Todoist の一覧は 50 ページ・10,000 件。アプリの作成容量はアクティブ 300 件（`PROJECT_CAPACITY`）。

### 2.2 1 回の Capture と単票観測

```text
Capture:  Notion  = 3 + P_a + P_c + R          （Writer を付けた場合 +1）
          Todoist = 2 + A + K + S + H
          未解決の完了意図 1 件ごとに、単票観測を 1 回加える
単票観測: → Todoist 完了:  Notion = 2、Todoist = 3 + A + S
          → Notion 完了:    Notion = 3、Todoist = 3 + A + S + H
```

### 2.3 CLI 操作ごと

`E` は `to_notion` が有効なら 1、無効なら 0。`X` は Capture 1 回、`O` は単票観測 1 回。

| 操作 | Capture 数 | 追加要求 |
| --- | --- | --- |
| status、`--status --intent` | 0 | なし（HTTP なし） |
| dry-run | 1（Writer が必要なら 2） | なし |
| apply 変更なし | E + 1 | なし |
| 作成 1 | E + 3 | `POST sync` 1、読み戻し GET 1。最後の Capture は新規分の GET +1 |
| 更新 1 | E + 2 | `POST sync` 1、読み戻し GET 1 |
| Todoist 完了 1（Notion → Todoist） | E + 2 | O × 3、`POST sync` 1 |
| Notion 完了 1（Todoist → Notion） | 3（E = 1） | O × 3、`PATCH` 1 |
| 複数操作 | E + 1 + W + (c > 0 なら 1) | 各操作の追加分。作成済みの紐付けは以後の Capture で GET が増え、作成だけなら合計 c(c−1)/2 + c |
| `local_state` | E + 1（隔離中は行ごとに +1） | なし |
| recover（メタデータ送信） | E + 2 | `POST sync` 1、GET 1 |
| recover（メタデータ読み戻し） | E + 2 | GET 1 |
| recover（Todoist 完了） | E + 1 | 読み戻し: O × 2。送信: O × 3 と `POST` 1 |
| recover（Notion 完了） | E + 1（E = 1） | 読み戻し: O × 2。送信: O × 3 と `PATCH` 1 |

上の表は apply・recover の 1 プロセス分である。実際の 1 操作は **事前の dry-run**（recover も同じ）を加える。完了の復旧では、このほかに 2.2 の規則で各 Capture（事前の dry-run を含む）に意図の観測が 1 回加わる（Writer のない Capture は Notion 完了を観測しない）。

`--initialize` と `--enable-writes` は、主体確認と Notion スナップショット・Todoist 一覧を 1 回読む（定期実行には含まれない）。

### 2.4 実測との照合

今回、次の既存試験を通常版で実行し、6 件すべて成功した [実測]。試験はループバックの台本どおりの要求数を検証する（ライブラリ層で、CLI の追加取得は含まない。課題 1 件、授業なし、各 1 ページ）。件数は上の式と一致した。

| 試験（`integrated/execution/tests.rs`） | 内訳 | Notion | Todoist |
| --- | --- | ---: | ---: |
| `integrated_no_changes_measures_only_two_shared_captures` | preview + apply（X × 2） | 8 | 6 |
| `integrated_creation_measures_readback_before_establishing_open_baseline` | preview + 作成 1 | 16 | 15 |
| `integrated_update_measures_reads_and_uses_reviewed_before_and_after` | preview + 更新 1 | 12 | 11 |
| `integrated_completion_to_todoist_keeps_the_existing_send_and_readback` | preview + Todoist 完了 1 | 18 | 25 |
| `integrated_completion_to_notion_measures_one_status_only_patch` | preview + Notion 完了 1（Writer あり） | 25 | 24 |
| `integrated_capture_reuses_a_bound_ancestor_observation` | 祖先の GET の共有 | — | — |

#### 5E-1 の照合

上の既存試験に加え、式を検証する合成試験を追加した [実測]。**2.2・2.3 の式と一致しないケースはなかった**（直したのは `P_c` の表記だけ）。値は Notion/Todoist の要求数。

ライブラリ層（`bench/model_tests.rs`。apply は事前の dry-run を含まない）:

| 対象 | 条件 | 式 | 実測 |
| --- | --- | --- | --- |
| dry-run、変更なし apply | 3 件/ページ、課題 18・授業 5・アクティブ 11・K = 6 | X = (3+6+2, 2+4+6) | 11/12 |
| 空の一覧 | 課題 0・タスク 0（授業 3、関連なし） | X | 4/3 |
| ちょうど割り切れる件数 | 6 件、3 件/ページ | X（余分な空ページなし） | 5/4 |
| 作成 1 | | 3X + 作成後の GET 1 + 送信・読み戻し | 12/12 |
| 更新 1 | | 2X + 2 | 8/8 |
| Todoist 完了 1 | | 2X + 3O + 1 | 14/21 |
| Notion 完了 1 | 祖先 2、Writer あり | 2X + 3O + 1 | 20/30 |
| 複数操作 | 作成 2・更新 1・Todoist 完了 1 | 6 Capture、作成済みの再読 7、観測 3 | 30/50 |
| `local_state` | 基準 2 と作成 1 | X、書き込み 0 | 4/5 |
| recover（メタデータ送信） | | 2X + 2 | 8/10 |
| recover（メタデータ読み戻し） | | 2X + 1 | 8/9 |
| recover（Todoist 完了の読み戻し） | | dry-run X + O、apply X + 3O | 6/8、10/16 |
| recover（Notion 完了の読み戻し） | | 同上（Writer あり） | 8/8、14/16 |

CLI 層（`cli/todoist/tests/loopback/counts.rs`、課題 1・授業の関連なし、X = 4/3）:

| 対象 | `to_notion` 無効 | `to_notion` 有効 |
| --- | --- | --- |
| status | 0/0 | 0/0 |
| dry-run（Writer 不要） | 4/3 | 4/3 |
| 変更なし apply | 4/3 | 8/6（追加の Capture） |
| 作成 1 の apply | 12/12 | 16/15 |
| 更新 1 の apply | 8/8 | 12/11 |
| Todoist 完了 1 の apply | — | 18/25 |
| `local_state` の apply | — | 8/8 |
| Notion 完了の dry-run | — | 9/8（2 回目は Writer あり） |
| recover（メタデータ読み戻し） | 8/9 | — |

CLI の複数操作は、ライブラリの式に追加 Capture を加えた値になる [導出]。CLI の Notion 完了の apply は測定できない（§6.5）。

既存文書の数字との関係:

- [完了同期設計](TODOIST-COMPLETION-SYNC.md) §4 の `2 + A + K` は、現行の Capture の Todoist 分と一致する（S・H・意図の観測を除く）。
- 同 §6 の「合計 29 件」、§7 の「合わせて 25 件」は**単票のライブラリ経路**の値で、統合 CLI の要求数ではない（統合経路は上表のとおり大きい）。文書自身も共通プレビューを別に数えると書いている。
- 同 §3・§4 にあった矛盾時の「回数制限付きの再取得」は、どの経路にも実装がなかった。5E-1 のレビューで現行の方針に合わせて直した（§11）。

### 2.5 5 分間隔の試算

前提 [仮定]: 24 時間・1 日 288 周期・30 日 8,640 周期。C ≤ 100、全課題に授業の関連あり、R = S = H = I = 0、再試行なし、T ≤ 200。件数は次のとおりで、実データではない。

| 状況 | N | K | Notion/Capture | Todoist/Capture |
| --- | ---: | ---: | ---: | ---: |
| S1 開始直後 | 50 | 0 | 5 | 3 |
| S2 完了 100 件 | 150 | 100 | 6 | 103 |
| S3 完了 300 件 | 350 | 300 | 8 | 303 |
| S4 ストレス | 1,100 | 1,000 | 15 | 1,003 |

変更なし周期を **dry-run だけ**で終える場合（方式 A）:

| 状況 | Notion /時・/日・/月 | Todoist /時・/日・/月 |
| --- | --- | --- |
| S1 | 60・1,440・43,200 | 36・864・25,920 |
| S2 | 72・1,728・51,840 | 1,236・29,664・889,920 |
| S3 | 96・2,304・69,120 | 3,636・87,264・2,617,920 |
| S4 | 180・4,320・129,600 | 12,036・288,864・8,665,920 |

毎周期 dry-run と apply の両方を実行する場合（方式 B）は、`to_notion` 無効で上表の **2 倍**、有効で **3 倍**。

書き込みのある周期（S2、方式 A、`to_notion` 無効。Notion 完了だけは有効）:

| 周期の内容 | Notion | Todoist | 変更なし周期からの増分 |
| --- | ---: | ---: | --- |
| 変更なし | 6 | 103 | — |
| 作成 1 | 24 | 415 | +18・+312 |
| 更新 1 | 18 | 311 | +12・+208 |
| Todoist 完了 1 | 24 | 322 | +18・+219 |
| Notion 完了 1 | 43 | 527 | +37・+424 |
| `local_state` 1 回 | 12 | 206 | +6・+103 |

例 [仮定]: S2 で 1 日に作成 5・Todoist 完了 5 が別々の周期に起きると、増分は Notion +180、Todoist +2,655 で、日量は約 1,908・32,319。書き込みより**変更なし周期 × K** が支配的である。

所要時間の目安 [仮定: Todoist の往復 100 ms。実測ではない]: Todoist 分は 1 Capture で K = 100 が約 10 秒、300 が約 31 秒、1,000 が約 100 秒。Notion は間隔 350 ms により 1 Capture で少なくとも `(要求数 − 1) × 0.35` 秒（S1〜S4 で約 1.4〜4.9 秒）。K = 1,000 では書き込み 1 件の周期（4 Capture）が 300 秒を超える。

**レート制限**: 公式文書の値と、この試算への当てはめは §10。個別 GET などの Todoist の制限は記載がないので、上の試算の可否は判定しない。

K の増え方 [仮定]: 紐付けは削除されないので、K は累計の完了課題数に近い。例えば年 300 件なら、1 年後は S3、3 年強で S4 に当たる。Todoist で完了タスクを削除しても、Notion の完了ページを移しても、GET は減らず `Held` が増える [導出]。完了から長期間たったタスクの個別 GET が成功し続けるかも未確認で、404 になれば完了済みがすべて恒久的な保留になる。

## 3. ローカル処理

記号: B = 紐付け数、Hm・Hc = 全意図（確定・失敗を含む）の行数、I = 未解決意図、V = ラベル取り消し件数。

| 処理 | 場所 | 計算量・頻度 | 長期の増加要因 |
| --- | --- | --- | --- |
| DB を開く（`quick_check`、`foreign_key_check`） | `state.rs` `validate_store`、`completion::validate_schema` | DB 全体の走査。DB を開くたび（preview ごと、Writer の取得ごと） | DB サイズ、B、Hc |
| ローカル状態の読み込み | `integrated_plan_state` | 全紐付け・全基準・未解決意図。Capture ごと | B |
| スナップショット生成 | `snapshot.rs`、`active_tasks` | O(N + C + T)。メモ本文も保持 | N |
| メタデータ計画 | `plan::plan_sync` | O((N + T + B) log)。個別 GET があると計画を 2 回作る | N、B |
| 完了計画・所有権の照合 | `bound_todoist_reads`、`plan_completion`、`mapping.rs` | O(B log B)。ラベル・説明は文字数に比例 | B |
| ラベル取り消し | `label_revocations`、`apply_reviewed_at` の初期化 | O(N log B)、O(N × V) | V |
| 計画ハッシュ | `IntegratedPlanHash::from_payload` | 全紐付け・全行・アクティブ ID を直列化して SHA-256。Capture ごと | B、N |
| メタデータ復旧の判定 | `recovery::recheck` | O(I × (N + B + T)) の線形検索 | I |
| 完了復旧の判定 | `preview_recovery`、`Local::load` | 意図ごとに全紐付け・全基準を読み直し（O(I × B)）、API 観測も | I、B |
| 隔離 | `isolation::isolate` | O((B + T) log)。適用は行ごとに全 Capture | I |
| 適用 | `apply_writes` | W 回の Capture（ローカルも API も W 倍）、`verify_remaining` は O(N) | W、B |
| 件数の集計 | `StateStore::summary` | 意図 2 表の全走査。status と apply の終わり | Hm、Hc |

### 3.1 SQLite

- 検索に使える索引: 紐付けの `page_id`（主キー）・`task_id`（一意）・`(page_id, task_id)`、意図の `uuid`・`temp_id`、未解決意図の部分索引 2 件。
- 合成スキーマの `EXPLAIN QUERY PLAN` [実測、Python 同梱 SQLite 3.50.4。アプリの同梱版とは別]: 未解決意図の取得、ページごとの未解決確認、UUID の重複確認、他方の表との競合確認は索引を使う。`summary` は 2 表を全走査する。
- 永続化: `journal_mode=DELETE`、`synchronous=FULL`、`busy_timeout` 2 秒。
- コミット回数 [導出]: 作成は 4 回 ＋基準 1 回、更新 4 回、完了 4 回、基準の初期化・更新と取り消しは 1 件 1 回、変更なしは 0 回。
- 書き込みトランザクションは HTTP をまたがない。

### 3.2 容量、メモリ、削除

- **削除・圧縮の機構はない**。Todoist StateStore の製品コードに `DELETE`・`VACUUM` はなく、`completion_intents` は削除禁止のトリガーがある。紐付け、基準、確定・失敗した意図は残り続ける。削除してよいかは判断していない。
- 容量の参考値 [実測、合成行を Python で挿入。タイトルは短い]: 紐付け 1 件につき完了意図 1 件・確定したメタデータ意図 1 件で 100 件 0.36 MB、1,000 件 2.8 MB、5,000 件 13.9 MB。メタデータ意図 3 件では 1,000 件 5.1 MB、5,000 件 25.2 MB。空の DB は 70 KB。
- メモリは未測定。適用中は Capture を 2 つ（最初と直前）保持し、どちらも全ページ・全紐付け分を持つ [導出]。

### 3.3 排他ロックの保持時間

apply・recover は Writer lock を取ってから終了するまで保持し、すべての Capture と HTTP 待ちを含む。dry-run と status は Writer lock を取らない。実行が周期を超えると、次の apply・recover は終了コード 4（`target_busy`）になり、dry-run は並行して動いて要求数を増やす。

## 4. Phase 3E-5D からの引き継ぎ事項

### 4.1 `local_state` による延期

段階は Recovery → `local_state` → NewWrites の順で 1 つだけ選ぶ。

| 項目 | 内容 [導出] |
| --- | --- |
| 発生条件 | 所有ラベルの取り消し、または基準の初期化・更新が 1 件でもある。基準は、両側を揃って完了・再開した場合、基準のない紐付け（作成の途中停止後、メタデータ復旧後、v1 移行後）で発生する |
| 1 回の処理量 | すべての取り消しと基準を 1 回の apply で処理する（件数制限なし） |
| 通常に戻るまで | `local_state` の dry-run + apply を 1 回、その後の新しい dry-run + apply で他の書き込み。同じ実行内で続けて再プレビューすれば周期の遅れはなく、1 周期 1 apply なら 5 分遅れる |
| 継続する場合 | 毎周期、新しい取り消しか基準の変化が起き続けると、他の作成・更新・完了は延期され続ける。ラベルの場合は「外す → 取り消し → 付け直し → また外す」が周期より速いと起こり得る |
| 失敗する場合 | 基準の保存が失敗し続けると（時刻の逆行など）、毎回同じ段階で止まり、他の書き込みが進まない |
| 承認 | 基準だけなら承認範囲は不要（確認したハッシュは必要）。取り消しがあると `metadata` が必要 |
| 再プレビュー | 適用後は `repreview_required: true`。古いハッシュは拒否される |

既存試験: `integrated_baseline_pass_precedes_metadata_and_forces_repreview` が基準更新の優先と他の行の `NotExecuted` を、`label_ownership_tests` が取り消し → 付け直しを確認している。5E-1 の模擬周期で、基準 2 件と作成 1 件の混在は作成が 1 周期遅れることを確認した（§6.7）。**毎周期の再発生による停滞を直接扱う試験はない**（5E-3、§6.9）。

同じ優先順位は Recovery にもある。実行可能な復旧候補があるのに対応する復旧承認がないと、毎回 `approval_missing` になり、通常の同期も進まない。

### 4.2 更新上限による停止

`apply_reviewed_at` は段階の処理より前に `within_limits` を確認する。

| 項目 | 内容 [導出] |
| --- | --- |
| 停止条件 | 作成・更新・各方向の完了のどれか 1 つでも上限か容量を超える（復旧段階は選ばれた 1 件だけで判定） |
| 止まる範囲 | 全操作。リモートに書かない**基準更新とラベル取り消しも**止まる |
| ラベル | 外された所有ラベルは「付け直し」の更新候補としても数える。k 件外されて、他の更新と合わせて上限を超えると停止する |
| 自動で解消するか | しない。何も実行されないので候補は減らず、Notion の変更が増えれば超過も増える。**永続的な停止になる** |
| 解消方法 | 利用者がラベルを手で戻す（取り消し前なら所有権を維持）、Notion の授業の関連を外すか超過分の変更を戻す、または上限を上げて**全範囲を再承認**する（上限は承認の文脈に含まれる） |
| 作成にも同じ | 一度に上限を超える件数の課題が追加されると（学期初めの一括取り込みなど）、同様に全体が止まる |

全体停止は意図した仕様で、`integrated_missing_scope_or_limit_blocks_the_whole_batch` などが確認している。取り消しを含む超過は 5E-1 の `exceeded_update_limit_also_blocks_the_label_revocation` で確認した（2 周とも `Limits`、DB 不変）。

安全性を保った改善の検討点:

- ローカルの取り消しだけを上限の対象外にしても、取り消し後の計画に付け直し候補が残るので、**それだけでは停止は解消しない**。
- 解消には「ローカル段階は新規書き込みの上限と独立に適用する」か「上限内の一部だけを適用する」が必要になる。前者は基準更新の停滞だけを解き、後者は全体停止という仕様と承認の意味を変える。どちらもレビューが必要で、今回は採否を決めない。
- 製品を変えない対策として、停止を検知して通知する運用、定期実行用の上限の見直しがある。

## 5. ボトルネックと長期運用のリスク

| # | 内容 | 影響 | 根拠 |
| --- | --- | --- | --- |
| 1 | 完了済み・消失した紐付けの個別 GET が毎 Capture 発生 | 要求数と時間が累計件数に比例。5 分周期を超え得る | 導出（式は既存試験と一致） |
| 2 | 書き込みごとの全 Capture | W × K の要求。ロック保持が長くなる | 導出・実測（K ≤ 1） |
| 3 | 個別 GET の失敗で中断しない | 流量制限の増幅、`plan_hash_mismatch` の頻発 | 導出 |
| 4 | 上限超過の永続停止 | 無人運用で同期が止まり続ける | 導出 |
| 5 | CLI の追加 Capture | `to_notion` 有効の apply は常に +1 | 導出 |
| 6 | `local_state`・復旧の段階優先 | 他の課題の遅延、停滞 | 導出 |
| 7 | 恒久的な `Held` | 毎周期が終了コード 3・6 になり、本当の異常を見分けにくい | 導出 |
| 8 | Notion の全件取得 | N に比例（100 件ごと）。9,999 件で失敗 | 導出 |
| 9 | DB と意図の蓄積 | 整合性検査・読み込み・ハッシュが線形に増加。容量は当面小さい | 導出・参考実測 |
| 10 | 定期実行の未設計 | 承認済みハッシュの渡し方、実行の重なり、429 後の待機、周期内の累積書き込み上限がない | 導出 |

10 について: apply は確認済みハッシュが必須である。無人で dry-run の出力をそのまま渡すと、人が内容を確認するという前提が変わる。Phase 7 までに設計レビューが必要で、性能対策とは別に扱う。

## 6. ベンチマーク基盤（5E-1 で実装）

テストコードだけで構成する。製品コードは変更していない。

### 6.1 構成

| ファイル | 内容 |
| --- | --- |
| `src/todoist_sync/integrated/execution/bench.rs` | 入口。`bench_run`（測定）、`bench_child`（子プロセス）、スモーク条件、JSON Lines の出力 |
| `bench/server.rs` | 経路式の合成 Notion・Todoist サーバー。ページング、遅延、失敗の注入、全要求の記録、書き込みの適用と重複の判定 |
| `bench/data.rs` | 条件（`Spec`）から合成ページ・タスク・StateStore を固定の順序と ID で作る |
| `bench/runner.rs` | 1 回の dry-run または apply の実行と計測。測定時は子プロセス、件数試験は同じプロセス内 |
| `bench/model_tests.rs` | 通常の回帰に含める要求数の検証 15 件。時間の判定はない |
| `src/cli/todoist/tests/loopback/counts.rs` | CLI 層の要求数の検証 3 件（全機能版のみ） |

- 親子プロセスの方式は強制終了試験と同じ考え方だが、経路と記録の要件が違うので `crash_tests` の fixture は共通化していない。`Request` の読み取り、合成スキーマ、タスクの雛形は既存のものを使う。
- 追加で触った既存のテストコードは、授業ページの雛形の公開（`notion/http_tests/snapshot.rs`）、`Bridge` の要求記録（`cli/todoist/tests/loopback.rs`）、モジュールの登録だけである。
- 測定の 1 試行は、種の StateStore の DB ファイルと合成リモートを複製してから、dry-run → apply を計画が `unchanged` になるまで（最大 `max_cycles` 回）繰り返す。dry-run と apply はそれぞれ別の子プロセス。承認は必要な範囲をすべて与える。
- サーバーは待機のない accept を使う。当初の 1 ms ポーリングは Windows のタイマー刻みで要求 1 件ごとに約 15 ms を加えていたため、直した。

### 6.2 起動方法

`AM_BENCH` を設定した場合だけ測定する。未設定の `cargo test` では `bench_run` と `bench_child` は何もしない。`--ignored` は使わない。次は Windows PowerShell 5.1 で実行を確認した手順である（リポジトリの直下で実行）。

```powershell
$env:AM_BENCH = 'smoke'
$env:AM_BENCH_SAMPLES = '20'
$env:AM_BENCH_WARMUP = '1'
$env:CARGO_TARGET_DIR = 'target/am-bench/build'
cargo test --release --locked --offline --lib bench_run -- --nocapture --test-threads=1
Remove-Item Env:AM_BENCH, Env:AM_BENCH_SAMPLES, Env:AM_BENCH_WARMUP, Env:CARGO_TARGET_DIR
```

デバッグ版は `--release` を外し、別の `CARGO_TARGET_DIR` を使う。Linux・macOS では同じ環境変数を指定する（未実行）。macOS は `TMPDIR="$(realpath "$TMPDIR")"` も必要。

| 環境変数 | 既定 | 内容 |
| --- | --- | --- |
| `AM_BENCH` | 未設定（測定しない） | `smoke`、または条件の JSON 配列ファイル（パッケージ直下からの相対パスか絶対パス。UTF-8、BOM 可） |
| `AM_BENCH_SAMPLES` | 3 | 本測定の回数。p95 は 20 回以上の場合だけ出す |
| `AM_BENCH_WARMUP` | 1 | 集計に含めない回数（記録には `warmup: true` で残す） |
| `AM_BENCH_ONLY` | なし | 名前に文字列を含む条件だけ実行 |
| `AM_BENCH_OUT` | `target/am-bench/bench-<UTC>.jsonl` | 出力先。`target/` は Git 対象外 |

条件ファイルの例:

```json
[
  {"name":"example-latency","courses":2,"unchanged":5,"completed":5,"missing":1,"moved":1,
   "intent_history":2,"latency_ms":20,"max_cycles":2},
  {"name":"example-timeout","completed":2,"client_timeout_ms":500,
   "faults":[{"endpoint":"GET /api/v1/tasks/{id}","hold_ms":1000,"count":1}]}
]
```

### 6.3 パラメータ（`Spec`。未指定は 0 か既定値）

| 項目 | 内容 |
| --- | --- |
| `name`、`seed`（既定 1） | 条件名、合成タイトルを固定する種 |
| `courses` | 授業数。1 以上なら紐付け・作成候補に授業の関連を付ける |
| `unchanged`、`unmanaged_tasks`、`unlinked_completed` | 整合したアクティブな紐付け、手動のアクティブタスク、紐付けのない完了ページ |
| `completed`、`missing`、`moved` | 完了済み、404、別プロジェクトの紐付け |
| `create`、`update`、`complete_todoist`、`complete_notion` | 各書き込み候補 |
| `ancestors` | Notion 完了候補ごとの、一覧外の完了祖先の数 |
| `baseline_pending`、`label_revocations` | `local_state`（基準なし、所有ラベルの削除。後者は `courses` が必要） |
| `intent_history`、`unresolved` | 完了済み紐付けごとの確定した更新意図、未解決（unknown）の更新意図 |
| `notion_page_size`（100）、`todoist_page_size`（200） | サーバー側のページ件数 |
| `latency_ms`、`client_timeout_ms`（10000） | 全応答の遅延、クライアントのタイムアウト |
| `faults` | `endpoint`、`status`（0 は無応答で `hold_ms` 保持）、`retry_after`、`skip`、`count`、`apply_first`、`after_write` |
| `limit_create`、`limit_update` | 未指定は候補がすべて収まる値（完了の上限は候補数） |
| `to_todoist`、`to_notion`（true） | 完了の書き込み方向 |
| `max_cycles`（3） | 1 試行の最大周期数 |

アクティブタスク数は `unchanged + update + complete_todoist + baseline_pending + label_revocations + unresolved + unmanaged_tasks`、Notion の課題数は紐付け・作成候補・`unlinked_completed` の合計になる。合成の完了意図の蓄積と、完了の未解決意図の種は作れない（件数試験では失敗の注入で作る）。

### 6.4 出力形式

JSON Lines。1 行 1 レコードで、`record` が種類を示す。

| `record` | 主な項目 |
| --- | --- |
| `environment` | `os`、`arch`、`logical_cpus`、`rustc`、`profile`、`all_features`、`warmup`、`samples`、`notion_request_interval_ms`（0） |
| `condition` | `spec`、`seed_ms`、種の DB の `bytes`・`change_counter`・`bindings`・`intents`・`journaled_sends` |
| `step` | `name`、`sample`、`warmup`、`cycle`、`step`（`dry-run`・`apply`）、`outcome`、`traffic`、`database_before`・`database_after`、`commits`、`journal_sampled_max_bytes` |
| `summary` | 条件・周期・段階ごとの `elapsed_us`・`server_busy_us`・`outside_server_us` の p50・p95・max |

`outcome`: `elapsed_us`、`lock_us`、`phase`、`hash`、`block`、`within_limits`、`counts`（dry-run は計画の操作、apply は結果の状態）、`notion_logical_reads`・`notion_retries`、`peak_memory_bytes`・`start_peak_memory_bytes`。
`traffic`: `notion_requests`・`todoist_requests`、`by_endpoint`、`captures`、`single_observations`、`individual_gets`、`retries`、`failed_responses`、`writes_arrived`・`writes_applied`・`writes_duplicate`、`server_busy_us`。

### 6.5 指標の定義と制約

| 指標 | 方法と意味 | 制約 |
| --- | --- | --- |
| 要求数 | サーバーが受けた要求を、サービスとメソッド・パス型で数える。読み取りの POST（`sync (read)`、`query`）と変更（`sync (commands)`、`PATCH`）は別の分類 | — |
| Capture 数 | 授業スキーマの GET の回数 | その GET 自体を再試行させる条件では多く数える |
| 個別 GET | `GET /api/v1/tasks/{id}` の全件（読み戻し・祖先を含む） | 内訳は分けない |
| 再試行 | 直前に失敗（無応答・429・5xx）したのと同じ要求の到着 | Notion はクライアントの `notion_retries` もある |
| 送信試行・到達・適用 | 送信前に記録された意図（`journaled_sends` の差）、サーバー到達、状態への反映、同じ UUID・完了済みページへの再適用 | **サーバーに届かなかった送信試行は数えられない**。復旧の再送は意図が増えない |
| 全体時間 | 子プロセス内で、preview・apply の呼び出しの単調時計 | クライアント生成、プロセス起動、CLI の設定・資格情報の読み込みを含まない |
| API 待機・ローカル処理 | `server_busy_us`（サーバーの処理と注入した遅延）と、残り（`outside_server_us`） | **クライアント側の API 待機と純粋なローカル処理は分離できない**（製品の計測が必要なので未対応）。残りは接続・直列化・解析・DB を含む。無応答の要求は `server_busy_us` が欠けることがある |
| ロック保持時間（代替指標） | apply の呼び出し全体の時間 | 厳密な保持時間ではない。取得前の処理を含む。dry-run はなし |
| ピークメモリ | 子プロセスの最大常駐量（Windows は `K32GetProcessMemoryInfo`、Linux は `VmHWM`、macOS は `ru_maxrss`） | テストハーネス分を含む。Linux・macOS の取得は未実行 |
| StateStore 容量 | DB ファイル長 | — |
| journal | 1 ms ごとにディレクトリ一覧の journal の大きさを見る | **下限値**。短い journal は見逃す |
| DB 書き込み回数 | SQLite ヘッダーの変更カウンタの差（コミット数） | ページ書き込み量や fsync 回数ではない |

実環境と異なる点: Notion の 350 ms の送信間隔はモックでは 0。TLS なしで、要求ごとに接続を閉じる。サイズ上限、関連プロパティのページング、セクションは扱わない。Completion Writer は Notion 完了の候補がある条件だけで渡す。

CLI 経由の測定は件数だけで、時間は測らない。CLI の Notion 完了の **apply** は、製品が実在の送信先以外への Writer の観測と PATCH を拒否するので、bin の試験では実行できない（ライブラリ層で検証し、CLI は dry-run の 2 回の Capture まで検証した）。bin で実行するには製品コードの変更が必要なので行っていない。

測定基盤の負荷: journal の監視スレッドは 1 ms ごとに一覧を読み、サーバーは同じ機械で動く。p50 は同じ機械の中の比較にだけ使う。

### 6.6 計測値を読むときの注意

- **ロック保持時間は測っていない。** `lock_us` は apply の呼び出し全体の時間で、代替指標である。ロック取得前の処理を含み、取得と解放の時刻ではない。
- **journal の大きさは観測できた下限値**である。1 ms の間隔より短い journal は記録されない。
- **全体時間からサーバー処理時間を引いた値（`outside_server_us`）は、純粋なローカル処理時間ではない。** ループバックの接続、直列化、解析、DB、同期待ちを含む。
- **モックへの到達数と、クライアントの送信試行数は別である。** 数えているのは到達で、届かなかった試行は含まない。`journaled_sends` は送信前に記録された意図の数で、再送を数えない。
- **ライブラリ層と CLI 層は測定範囲が違う。** ライブラリ層（`bench/`）は preview・apply の呼び出しで、CLI の追加 Capture、設定と承認の読み込み、資格情報、プロセス起動を含まない。時間とメモリはライブラリ層だけで測る。CLI 層（`loopback/counts.rs`）は要求数だけを検証する。
- **完了意図は事前に蓄積できない。** `intent_history` はメタデータの更新意図だけで、確定した完了意図の長期蓄積と、未解決の完了意図の種は作れない。未解決の完了は、件数試験で読み戻しの失敗を注入して作る。測定条件に使うには基盤の追加が必要。
- **固定される内容は、件数、構成、ID、タイトル（`seed`）である。** 未解決意図と完了候補の時刻、合成リモートの完了時刻、製品が生成する UUID、DB の作成時刻と計画ハッシュは実行ごとに異なる。
- 記録する `rustc` は実行時の `PATH` の `rustc` で、ビルドに使ったものと同じであることは保証しない。
- 子プロセスは 30 分で打ち切る。サーバーが対応しない要求などで処理が失敗した場合は、件数を読む時点で失敗にする。強制終了した場合は一時ディレクトリが残り得る。
- **Todoist の REST（個別 GET、一覧など）のレート制限は未確認**である。Sync の制限を当てはめない。
- **完了済みタスクの個別 GET が成功することは公式の保証ではない。** 公式はアクティブなタスクを返すと記載しており、現行の動作は 2026-11-29 の実測に依存する。合成サーバーはこの実測どおりに 200 を返す。
- **差分同期で完了・削除・移動・再開を検出できる保証は未確認**である。

### 6.7 スモークテストの結果（2026-11-30）

Windows 11、16 論理 CPU、rustc 1.97.1。release は 20 回（暖機 1）、debug は 3 回。要求数・コミット数・結果は全試行と両プロファイルで一致した。時間とメモリは**合成サーバー・遅延なしの参考値**で、実環境の時間ではない。表は release の p50／p95／max（ms）。

| 条件 | 段階 | Notion/Todoist | Capture | 個別 GET | コミット | 時間 | debug p50 |
| --- | --- | --- | ---: | ---: | ---: | --- | ---: |
| アクティブ 10・完了 0（授業 2） | dry-run | 5/3 | 1 | 0 | 0 | 9.1/9.7/9.9 | 16.6 |
| アクティブ 10・完了 100（授業 2） | dry-run | 6/103 | 1 | 100 | 0 | 53.2/69.1/75.5 | 111.6 |
| 更新 1 | apply | 8/8 | 2 | 1 | 4 | 44.0/46.0/46.8 | 55.0 |
| 新規 1 | apply | 12/12 | 3 | 2 | 5 | 51.5/53.1/56.0 | 69.1 |
| 複数ページ（3 件/ページ） | dry-run | 10/10 | 1 | 4 | 0 | 14.3/15.1/17.2 | 25.2 |
| 429、`Retry-After: 0` | dry-run | 4/9（再試行 1） | 1 | 6 | 0 | 62.9/66.2/77.0 | 69.7 |
| 429、`Retry-After: 6` | dry-run | 4/8（再試行 0、保留 1） | 1 | 5 | 0 | 11.7/13.0/27.1 | 18.8 |
| `local_state` 混在 | 1 周目 apply | 4/5 | 1 | 2 | 2 | 18.0/27.3/38.4 | 22.8 |
| 同上 | 2 周目 apply（作成） | 12/12 | 3 | 2 | 5 | 53.8/63.5/64.2 | 68.5 |
| 更新上限超過（取り消し 1 を含む） | apply × 3 周 | 5/3 | 1 | 0 | 0 | 10.8/12.0/12.2 | 16.3 |

- `local_state` 混在は、基準 2 件の適用 → 次の周期で作成 → 3 周目に `unchanged`。他の書き込みは 1 周期遅れた。
- 更新上限超過は 3 周とも `Limits` で、取り消しを含む候補（取り消し 1・更新 3）は減らなかった。
- `Retry-After: 0` の時間は 50 ms の再試行待ちを含む。
- ピークメモリは release 約 11〜13 MB、debug 約 18〜20 MB。journal の観測最大は更新 21 KB、作成 29 KB。DB は 10 件で約 80 KB、110 件で 295 KB。
- 種の作成は紐付け 1 件あたり約 14 ms（110 件で約 1.6 秒）。

### 6.8 5E-2 の測定計画（確定、未実施）

通信遅延なしの基礎性能を測る。429、遅延、タイムアウト、停滞、上限超過の本格測定は 5E-3 で行う。

共通条件: Windows、release、`latency_ms` 0、失敗注入なし、授業 10、`--test-threads=1`、同じ機器で続けて実行する。件数は仮定で、実データではない。

| 区分 | 暖機／本測定 | 時間の扱い |
| --- | --- | --- |
| 通常規模（アクティブ 10・50・100、完了 0・100） | 1／20 | p50・p95・最大 |
| ストレス（アクティブ 300、完了 1,000・5,000） | 1／5 | p50・最大。**5 件の裾は参考値で、安定した p95 の評価には使わない**（`summary` の p95 は出ない） |

直積はとらず、軸ごとにボトルネックを特定できる組み合わせを選ぶ。

| ID | 目的 | 条件 |
| --- | --- | --- |
| B1 | 通常規模の基準（K の影響） | アクティブ 10・50・100 × 完了 0・100、書き込みなし |
| B2 | ストレス | アクティブ 300 × 完了 1,000・5,000、書き込みなし |
| B3 | 書き込み 1 件 | アクティブ 50 × 完了 0・100。作成・更新・Todoist 完了・Notion 完了を各 1 件 |
| B4 | 複数件（W × K） | アクティブ 50 × 完了 100 で 6 件・20 件の混在、完了 1,000 で 6 件 |
| B5 | ページネーション境界 | 課題 100・101・201、授業 100・101、アクティブ 200・201 |
| B6 | 祖先の取得数 | Notion 完了 1 件の祖先 1・5・50・51（51 は上限超過で保留になることを確認） |
| B7 | 対象外の紐付け | 404・プロジェクト外移動を各 10・100（アクティブ 50） |
| B8 | bindings の蓄積 | 完了 100・1,000・5,000（アクティブ 10）。確定した更新意図 0・3 件/紐付け |

- アクティブ 300 は作成容量の上限なので、作成の条件には使わない。
- 書き込みありの条件は、収束までの dry-run と apply を別々に集計する。
- 紐付け 5,000 件は課題 5,000 ページ超になる（上限は 9,999）。種の作成は約 14 ms/件（110 件での実測）から、1 条件で 1〜数分の見込み [仮定]。意図の履歴を加えると更に長くなる。
- 350 ms の送信間隔は含まれないので、要求数から別に示す。
- 報告には要求数、コミット数、時間、ピークメモリ、DB と journal の大きさを含め、通常規模とストレスを分ける。

### 6.9 5E-3 の測定条件（案）

| 内容 | 条件 |
| --- | --- |
| 応答遅延、無応答 | 50・100・300 ms × B1、タイムアウト |
| 429 | 一覧・個別 GET・Notion query・書き込み。`Retry-After` 0・1・6・61、単発・連続 |
| Notion の `public_api_request_blocked` | 再試行しないと記載された 429 を現行実装が最大 3 回試行すること。合成サーバーに理由を返す機能の追加が必要 |
| 未解決意図 | 1・5・20 件 × 完了 100（完了の意図を事前に作る仕組みの追加が必要） |
| 停滞 | `local_state` の毎周期の再発生、作成・更新・取り消しの超過 |
| 矛盾の波及 | 矛盾 1 件が他の Todoist 完了候補を保留する影響（§11） |

Ubuntu で測定する（5E-4）までは、本番想定の性能は未検証である。

## 7. 最適化候補と安全性への影響

**採否は決めていない**。測定と設計レビューの後に判断する。

| 候補 | 期待効果 | 安全性への影響・条件 |
| --- | --- | --- |
| O1 定期実行は dry-run の段階が書き込み・ローカル更新の場合だけ apply する | 変更なし周期が 1/2〜1/3 | 製品変更なし。ハッシュの扱いは §5 の 10 の設計が必要 |
| O2 周期を状況に応じて変える（夜間を長くする等） | 周期数に比例して削減 | 製品変更なし。同期遅延が増える |
| O3 整合して完了した紐付けの個別 GET を省く・間引く | K の大部分を削減。効果が最大 | 削除・移動の検出が遅れる。再開はアクティブ一覧に戻れば検出できるが、移動先での再開は見えない。未確認の状態を「完了確認済み」と扱わない新しい区分、計画ハッシュの版、場合により schema の変更が必要 |
| O4 流量制限などの失敗で Capture を中断し、Todoist にも待機を持つ | 増幅と不一致を防ぐ。要求は減る | 書き込まない方向。ただし 1 件の失敗で全体が止まる。再試行条件の変更なのでレビュー必須 |
| O5 `to_notion` 有効時の追加 Capture をなくす | apply 1 回につき X 削減 | Writer の資格情報を不要な時にも読むことになり得る。「必要な時だけ要求する」試験と方針に関わる |
| O6 同じ実行内で、不変に近い読み取り（主体・プロジェクト・スキーマ）を再利用する | Capture ごとの定数分（小） | 共有化・公開化や主体の変化を送信直前に検出する保護が弱くなる。効果が小さくリスクがある |
| O7 完了意図の観測で、共有取得を再利用する | I × (3 + A) 削減 | 観測時刻の順序と鮮度の条件に関わる。通常は I = 0 で効果は限定的 |
| O8 書き込み前の全 Capture を対象の再照合に置き換える | W × K を削減 | 未処理の行・新しい意図・容量の全体照合が失われる。現行の保護を弱めるので、O3 より後に検討 |
| O9 ローカル段階を上限と独立にする、同一実行で再プレビューを続ける | 停滞と遅延の軽減 | §4 のとおり超過の停止は完全には解けない。承認とハッシュの意味が変わる |
| O10 履歴の圧縮・削除 | DB の走査と容量 | 復旧の証跡、UUID の一意性、所有権の記録を失う危険がある。現状の容量では優先度が低い |
| O11 Todoist の差分同期（`sync_token`）（5E-4 の候補、未実装） | 一覧と個別 GET の大部分を削減し得る | 完了・削除・移動の返り方と token の失効が公式文書に記載なし。token と観測の永続化、欠落時の全件照合、直前の再照合との関係の設計が必要。部分同期にも 1,000 回/15 分の制限 |
| O12 Notion の 429 `public_api_request_blocked` を区別して再試行しない（5E-3 で測定、5E-4 の改善候補） | 無駄な再試行をなくし、公式の指示に従う | 再試行条件の変更なのでレビュー必須。エラー本文の読み取りが必要になるが、本文を保持・出力しない方針を守る |

## 8. 実施順序

各段階の完了時にレビューを受け、次へ進まない。

| 段階 | 内容 | 状態 |
| --- | --- | --- |
| 5E-0 | 現状調査と計画 | 完了（承認済み） |
| 5E-1 | ベンチマーク基盤、件数の検証、公式文書の確認、再取得の不一致の調査 | 完了（承認済み） |
| 5E-2 | Windows で通信遅延なしの基礎性能測定（§6.8） | 未着手 |
| 5E-3 | 障害、遅延、停滞、上限超過（§6.9） | 未着手 |
| 5E-4 | Ubuntu（可能なら macOS）で再測定。差分同期などの最適化候補の設計と採否のレビュー | 未着手 |
| 5E-5 | 承認された変更だけを実装し、両構成の回帰と再測定 | 未着手 |

指示（5E-1）で「差分同期は 5E-4 の最適化候補」とされたため、5E-0 の段階番号（最適化の設計を 5E-5）から、設計を 5E-4 にまとめた。その後に 3E-5F（最終レビュー）へ進む。

## 9. 追加調査が必要な項目

- Todoist の個別 GET など `sync` 以外の要求の制限（公式文書に記載なし）。
- `sync_token=*` で `resource_types=["user"]` だけを指定する要求が、完全同期の上限に数えられるか。
- Notion のワークスペース単位の上限値（LMS 同期など同じワークスペースの他の接続と共有）。
- 完了から長期間たったタスクの `GET /api/v1/tasks/{id}` が成功し続けるか（公式はアクティブなタスクを返すと記載）。
- 差分同期で完了・削除・移動・再開がどう返るか、`sync_token` の失効（公式文書に記載なし）。
- 実環境の応答時間、応答サイズ、実際の年間課題数・授業数。
- 矛盾 1 件が他の Todoist 完了候補も保留にする影響の評価（§11、5E-3・3E-5F）。
- Notion の 429 `public_api_request_blocked` を区別していない（§10.1）。5E-3 で測定し、5E-4 の改善候補とする（§7 の O12）。
- 定期実行の方式: ハッシュの受け渡し、承認の考え方、重なりの回避、429 後の待機、周期内の累積書き込み上限、終了コードと通知。

## 10. 公式 API 文書の確認（確認日 2026-11-30）

公開の公式文書だけを読んだ（補助エージェントの Web 取得を経由）。実 API・認証が必要なサービスには接続していない。Todoist の OpenAPI は一部だけ読んだ。「記載なし」は読んだ範囲で見つからなかったという意味で、機能がないことの保証ではない。制限値は変更され得る。

### 10.1 Notion

| 項目 | 公式の記載 | 適用範囲・現行実装との関係 |
| --- | --- | --- |
| 接続単位の上限 | 60 秒の枠で、Business・Enterprise は 600 要求（平均 10/秒）、その他のプランは 180 要求（平均 3/秒）。枠内は一度に使ってもよい。データソースの query は別に接続ごと約 3 要求/秒 | [Request limits](https://developers.notion.com/reference/request-limits)。接続（連携）ごと。現行の 350 ms 間隔は 1 クライアントで約 171 要求/分。プロセスをまたぐ間隔は調整しない |
| ワークスペース単位 | 全接続で共有し、プランに応じる。**数値は記載なし**。`Retry-After` が 1 分を超えることがある。エンドポイント別の制限もある | 同上。60 秒超の `Retry-After` は現行実装が失敗にする |
| 429 | `rate_limited`。`Retry-After` は整数の秒（接続の制限では最大 60）。本文の `additional_data` に理由と待ち時間。待って指数バックオフとジッタで再試行し、回数を限る。`public_api_request_blocked` は再試行しない | [Status codes](https://developers.notion.com/reference/status-codes)。現行は `Retry-After` を使う。**理由は読まないので、再試行しない指定も最大 3 回試行する** |
| 529 | `service_overload`。`Retry-After` に従い、429 と同じく再試行 | 同上。現行と一致 |
| 読み取りの上限 | 一覧は 1〜100 件。query は 1 回の条件につき最大 10,000 件で、`request_status` が `incomplete` になる。ページ取得の関連は最大 25 件 | [Query a data source](https://developers.notion.com/reference/query-a-data-source)、[Retrieve a page](https://developers.notion.com/reference/retrieve-a-page)。現行は `request_status` を確認し、合計 10,000 件で失敗する |
| 条件付き更新 | `PATCH /v1/pages/{id}` の ETag・`If-Match`・版の前提条件は**記載なし**。409 `conflict_error` はデータの衝突の可能性として記載 | [Update page](https://developers.notion.com/reference/patch-page) |
| 取得できるページ | `in_trash`・`is_archived` のフラグがある。削除済みを 404 にせず返すという明文は記載なし | 同上 |

### 10.2 Todoist

**Sync の制限は `POST /api/v1/sync` の制限であり、REST の制限として扱わない。**

| 項目 | 公式の記載 | 適用範囲・現行実装との関係 |
| --- | --- | --- |
| Sync の制限 | 利用者ごとに 15 分で、部分同期 1,000 回、**完全同期 100 回**。1 要求のコマンドは最大 100。本文 1 MiB、処理の時間切れ 15 秒。アプリ単位の制限は記載なし | [Request limits](https://developer.todoist.com/api/v1/request-limits.md) |
| REST（tasks・projects・sections）の制限 | **数値の記載なし** | 個別 GET の件数 K が許容されるかは文書からは判断できない |
| 429 | 一覧に 429 の説明。`error_extra.retry_after`（秒）は 429 以外でも返り得る。`Retry-After` ヘッダーとバックオフ方法は記載なし | [Sync overview](https://developer.todoist.com/api/v1/sync/overview.md)。現行はヘッダーと本文の両方を読む |
| Free（Beginner） | 個人プロジェクト 5、プロジェクトのアクティブタスク 300、アクティビティ履歴 1 週間。プラン別の API 制限は記載なし | [Usage limits](https://www.todoist.com/help/account-and-billing/plans/usage-limits-in-todoist-e5rcSY)、[Pricing](https://www.todoist.com/pricing)。300 は `PROJECT_CAPACITY` と一致 |
| 差分同期 | `sync_token=*` で全データ、以後は返された token で変更分。応答に `sync_token`・`full_sync`。完全同期は初回だけが望ましい。token の失効・古い token の挙動は**記載なし** | [Sync overview](https://developer.todoist.com/api/v1/sync/overview.md) |
| 完了・削除・移動・再開 | タスクに `checked`・`is_deleted`・`completed_at`。再開は `checked` が戻る。**差分同期で完了・削除・移動がどう返るかは記載なし**。完全同期は「アクティブなデータ」と記載（完了を含まないというのは推測） | [Sync tasks](https://developer.todoist.com/api/v1/sync/tasks.md) |
| 完了一覧 | 完了日指定は 1 回の範囲が最大 3 か月、期限日指定は最大 6 週。**どこまで過去を取れるか、プラン差は記載なし** | [Tasks](https://developer.todoist.com/api/v1/tasks.md) |
| 個別 GET | 「アクティブ（未完了）なタスクを 1 件返す」。削除済みの扱いは記載なし | 同上。現行の完了確認は、完了タスクも 200 で返るという 2026-11-29 の実測に依存する |
| 条件付き更新・冪等性 | ETag・`If-Match`・版の前提条件は**記載なし**。成功したコマンドの UUID は少なくとも 14 日保持。失敗は記録されない | [Sync overview](https://developer.todoist.com/api/v1/sync/overview.md)。再送期限 13 日と整合 |

### 10.3 試算への反映

- 現行は Capture と単票観測のたびに `sync_token=*` の `POST /api/v1/sync`（`user` だけ）を送る。これが完全同期の 100 回/15 分に数えられる場合 [未確認]、5 分周期の変更なしは 15 分で 3 回（dry-run だけ）〜9 回で余裕がある。書き込みが多いと、Capture と観測の分だけ増え、数十件の一括処理で上限に近づき得る。
- Notion は S4 でも 1 周期 15 要求で、180/分には収まる。ただし dry-run と apply を続けて実行する場合の瞬間的な集中と、ワークスペース共有の上限は別である。
- 最も多い個別 GET の制限は分からないので、**5 分間隔の可否は引き続き判断しない**。
- 条件付き更新は両 API の文書に見つからず、5C の「再照合後の競合窓」を閉じる手段は確認できていない。
- 差分同期は個別 GET を減らす候補だが、完了・削除・移動の返り方が文書で保証されない。採用には合成試験に加えて実環境の観測（要承認）が必要。今回は実装していない。

## 11. 「回数制限付きの再取得」と実装の不一致（解消済み）

[完了同期設計](TODOIST-COMPLETION-SYNC.md) §3（観測モデルの「矛盾」）と §4 の項目 3 は、5E-1 の調査時点で、個別 GET が取得不能・404・ID 不一致・一覧との矛盾の場合に、回数制限付きで再取得し、解消しなければ保留するとしていた。この記述は `0063216`（Phase 3D-2V）で加わった。

### 11.1 調査結果

| 経路 | 矛盾時の再取得 |
| --- | --- |
| `Capture::read`（dry-run、apply の最初と書き込み直前） | **なし** |
| `observe_completion`（完了の適用・復旧・読み戻し） | なし。適用・復旧は承認後に観測をもう 1 回行うが、これは**常に行う直前の再照合**で、矛盾を解消するための再取得ではない。不一致なら停止する |
| メタデータの読み戻し（`active_task`、`metadata_readback`） | なし |
| 単票のライブラリ経路（`preview_todoist_completion` など） | なし |
| クライアント層 | 転送の再試行だけ（429・タイムアウト・通信断・5xx、最大 3 回）。404、応答の矛盾は再試行しない |

### 11.2 追加した合成試験（`integrated/execution/contradiction_tests.rs`）

台本式サーバーは余分な要求で失敗するので、要求数の一致が「再取得がない」ことの確認になる。

| 試験 | 結果 |
| --- | --- |
| 一覧にあるが個別は完了／親が違う／404、一覧にないが個別は未完了 | 4 種とも `Held(Completion(TodoistObservation))`、観測は `Conflict`。再取得なし、承認範囲なし、書き込み 0、DB のバイト列不変 |
| 適用の書き込み直前の Capture だけが矛盾 | `PlanChanged`、`NotExecuted`、書き込み 0、意図 0、DB 不変 |
| 一時的な矛盾の後の次の dry-run | 通常の完了候補に戻る。ハッシュは変わる |
| 個別 GET の 429（`Retry-After: 0`） | 転送の再試行で 3 回、その後は保留。Capture は続行 |

既存の試験では、観測の変換（`individual_get_conflicts_and_incomplete_active_reads_stay_unverified`）、計画の保留（`incomplete_shared_reads_and_contradictory_detail_block_writes`）、単票の初回送信の保留（`initial_send_holds_incomplete_or_inconsistent_hierarchies`）を確認している。

### 11.3 区分

| 区分 | 判定 |
| --- | --- |
| 実装漏れ | **該当**。設計に書かれた項目が、統合経路にも単票経路にも実装されていない |
| 文書の誤り | 現行の挙動の説明としては誤り。意図して取りやめた記録は見つからない |
| 安全性の問題 | **見つからない**。矛盾は常に保留・停止で、書き込みと状態の変更を起こさない。作業は停止していない |

保留の影響 [導出]: 矛盾が続く紐付けは保留のままになる。`bound_todoist_reads` は矛盾が 1 件でもあると、一覧にある他の紐付けの子孫の判定も `Unknown` にするので、**同じ Capture の他の Todoist 完了候補も保留になる**。

### 11.4 決定（2026-11-30、案 A を採用）

同じ Capture 内の追加の再取得は要求しない。不確実な観測では書き込まず保留・停止し、次の同期で観測し直す。HTTP の失敗に対する既存の再試行は別の処理で、保護範囲と製品コードは変えない。[完了同期設計 §3「矛盾する観測の扱い」](TODOIST-COMPLETION-SYNC.md#矛盾する観測の扱い)と §4 を直した。矛盾 1 件が他の Todoist 完了候補も保留にする挙動は、5E-3・3E-5F の評価事項として残す。

検討した案:

| 案 | 利点 | 欠点・必要な作業 |
| --- | --- | --- |
| A 現行の保留を正式な方針にし、§3・§4 を直す | 追加の要求と時刻の扱いの変更がない。次の実行が実質の再取得になる。保護は試験で確認済み | 一時的な反映遅れでも 1 周期遅れる。dry-run と apply の間で起きると `plan_hash_mismatch` になる |
| B 矛盾した対象だけ、一覧と個別を上限 1 回読み直す | 一時的な矛盾を同じ実行で解消できる | 要求の増加、観測時刻の順序と鮮度の条件、ハッシュとの関係、再試行条件の変更（レビュー必須）。恒久的な矛盾は解決しない。反映遅れが即時の再読で解消するかは未確認 |

A を採用した理由は、実環境での矛盾の頻度が分かっておらず、現行が安全側であることである。B は頻度が問題になる証拠が得られた場合に改めて検討する。
