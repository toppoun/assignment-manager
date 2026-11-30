# Phase 3E-5D：所有権保護の実環境検証

状態：**D0〜D6 と D8 を実施済み（2026-11-30）。D7 は実施していない。**

この文書は次を区別する。

- **実測**（2節・3節）：2026-11-30 に Windows で、専用の Notion データソースと Todoist のテストプロジェクトを使って観測した結果。ユーザーが CLI を実行して報告した。作業エージェントは実 API、`local/`、資格情報、実 StateStore にアクセスしていない。
- **合成テスト**（4節）：実環境では確認していない挙動を含む。
- **手順と期待値**（5節）：次に実施する場合の手順。実施で分かった修正を反映した。
- **未検証事項**（6節）。

## 1. 以前の検証と対象範囲

実環境では、削除・移動したタスクの API 応答と完了の挙動を診断プログラムで、独立タスクの両方向の完了と片側再オープンの保留を通常 CLI で確認していた（[完了同期の設計と検証記録](TODOIST-COMPLETION-SYNC.md) §13・§15・§17）。

計画ハッシュの失効、複数操作の途中停止、承認の束縛、排他、障害復旧は合成テスト（`external_change_tests`、`contention`、`crash_tests`）に任せ、5D の対象にしなかった。

## 2. 実測結果

### D0：初期確認

- StateStore はスキーマ v2。紐付け1件、確定済み操作6件、未解決0件、全承認なし。
- 同期方向は**全方向 false**。metadata だけを true にして検証を始めた。
- StateStore と設定ファイルのバックアップを作成し、StateStore は複製元と複製の SHA-256 が一致した。
- Windows PowerShell 5.1 では `Path.GetFullPath` の2引数の形が使えず、絶対パスの判定と `Join-Path` の組み合わせに変えた。
- ローカルの関連プロセスと定期実行を確認した。これは分散排他でも、原子的な無稼働の証明でもない。

### D1〜D2：手動タスクと手動の値

| 工程 | 観測 |
| --- | --- |
| D1 | 同名の手動タスクと、対象ページへのリンクを説明に持つ手動タスクは、どちらも管理対象として採用されなかった。管理対象を1件作成して紐付けを確認し、手動の2件は変化しなかった |
| D2 | 手動ラベルと手動の説明を追加して Notion のタイトルを変更した。プレビューは `content` だけの更新1件（説明・ラベル・期限・優先度の更新なし）。適用後、手動ラベル、管理ラベル、手動の説明、管理リンクの保持を UI でも確認した。再プレビューは `unchanged` |

### D3：管理値の手動変更（すべて dry-run）

各変更の後に元へ戻し、DB のハッシュが不変で、正常な計画に戻ることを確認した。

| 変更 | 観測 |
| --- | --- |
| a. タイトル | `MetadataFields`、`content` / `todoist_edited` |
| b. 管理リンクの重複 | `MetadataFields`、`description` / `ambiguous_description` |
| c. 管理リンクを別ページへ変更 | `MetadataFields`、`description` / `ambiguous_description` |
| d. 管理している授業ラベルを手動で外す | 下記 |

D3-d の観測：

- `phase: local_state`、`label_revocations` 1件（`before` に授業ラベル、`retained` は空）。
- `update` 1件。手動ラベルを保ち、Notion 由来の授業ラベルを付け直す内容。
- `required_approvals: metadata_write`、`can_apply: false`、DB のハッシュは不変。
- **適用は実施していない。** 取り消しの保存、付け直し、その後の所有権は実環境で未確認。
- ラベルを手動で戻すと、`label_revocations` は空、`unchanged: 2`、`held: 0`。計画ハッシュは D2 終了時と一致した。

### D4：親子関係（階層の確認は dry-run のみ）

管理対象を1件作成した後に実施した。完了承認は発行せず、完了 API は実行していない。

| 工程 | 操作 | 観測 |
| --- | --- | --- |
| a | 管理対象に手動の子を追加 | `Metadata: has_subtasks` |
| b | Notion を完了にし、`to_todoist` を一時的に true | `Completion: HasChildren`、`children: Present`、`detail_supplied: true`、`complete_todoist: 0` |
| c | Notion を未着手に戻し、方向設定を復元。手動の子を最上位へ移動 | `unchanged: 3`、`held: 0` |
| d | 管理対象を手動タスクの子にする | `Metadata: subtask` |
| e | Notion を完了にし、`to_todoist` を一時的に true | `Completion: HasParent`、`detail_supplied: true`、`complete_todoist: 0` |
| f | Notion を未着手に戻し、方向設定と階層を復元 | 計画ハッシュは c と一致 |

階層の確認中、DB のハッシュは不変だった。手動タスクは削除せずに再利用し、最後は独立した手動タスクとして残した。

### D5：別プロジェクトへの移動

管理対象を1件作成して実施した。

- 移動中：`Completion: TodoistObservation`、`current` は `OutOfScope: Moved`、`detail_reasons: MissingFromActiveList`、`detail_supplied: true`。作成・更新・完了の候補は0。
- 元へ戻した後：同じ `task_id`、`unchanged: 4`、`held: 0`。移動前と復元後の計画ハッシュは一致し、DB のハッシュは不変だった。

### D6：Notion ページのゴミ箱移動と復元

管理対象を1件作成して実施した。

- ゴミ箱の間：終了コード0で該当の1件だけを保留。`notion` は `Unknown: Missing`、`Completion: NotionObservation`、Todoist は未完了、`detail_reasons: UncertainCurrentState`。作成・更新・完了の候補は0、他の4件は `unchanged`。
- 復元後：同じ `page_id` と `task_id`、`unchanged: 5`、`held: 0`。計画ハッシュはゴミ箱移動前と一致し、DB のハッシュは不変だった。
- 完全削除は行っていない。

### D7：不可逆な操作

**実施していない。** 紐付け済みタスクの完全削除と、データソース間の移動は実環境で未検証。

### D8：最終確認

- `--disable-writes` は成功（終了コード0）。
- `database: valid`、`schema_version: 2`、`bindings: 5`、確定済み操作11件、`pending: 0`。
- `active_tasks: 9`、未完了の基準5件。
- `unchanged: 5`、`held: 0`。作成・更新・完了・復旧・基準変更の候補はすべて0。
- 全6承認が `missing`。`metadata`、`to_todoist`、`to_notion` はすべて false。
- status と dry-run は終了コード0で、その前後の DB のハッシュは一致した。
- 検証用のページ、タスク、StateStore、ログは保持している。

## 3. 書き込み実績

| 対象 | 件数 |
| --- | --- |
| アプリによる Todoist の書き込み | 作成4、更新1の計5件。すべて `confirmed` |
| アプリによる Notion の書き込み | 0 |
| 完了同期の送信 | 0 |
| 復旧の送信 | 0 |

準備・状態変更・復元のためのユーザーの UI 操作と、ChatGPT による Notion MCP の操作は、この件数に含めない。

## 4. 管理ラベルの所有権（合成テスト）

D3-d で観察した挙動を、現行の統合同期経路で固定した（`src/todoist_sync/integrated/execution/label_ownership_tests.rs`）。製品コードは変更していない。**この節の適用結果は合成テストによるもので、実環境では確認していない。** 試験は `preview_integrated`・`apply_integrated` と合成 HTTP サーバーを使う。CLI の承認ファイル、終了コード、出力はこの試験の対象外である。

### 現行実装の挙動

授業が Notion に残ったまま、管理している授業ラベルをタスクから外した場合：

1. プレビューは `phase: local_state`。所有権の取り消し1件と、同じラベルを付ける更新候補を表示する。dry-run は StateStore を変えない。
2. 承認なしの適用は `ApprovalMissing`、違うハッシュは `PlanChanged` で止まり、DB は不変。
3. レビュー済みハッシュと `metadata` 承認による適用は、所有権の記録を取り消すだけで、リモートに書き込まない。`repreview_required` になる。
4. 次のプレビューは `phase: new_writes` で、ハッシュが変わる。手動ラベルを保って授業ラベルを付ける更新が出る。取り消し時のハッシュでは適用できない。
5. 改めて承認して適用すると、ラベルだけを送信する。**読み戻しが一致した後に**所有権を記録する。応答を失った場合や読み戻しが一致しない場合は、所有権を記録せず、未解決操作として残る。
6. 付け直した後の再プレビューは `unchanged` で、追加の送信はない。授業を Notion から外すと、アプリが付けたラベルだけを外す更新になる（プレビューまで確認）。

その他の場合：

| 場合 | 挙動 |
| --- | --- |
| 取り消しを適用する前に、同じ名前で手動で付け直す | 所有権の記録は保たれ、`unchanged` |
| 取り消した後、付け直しの前に、ユーザーが同じ名前（大文字小文字違いを含む）を付ける | 所有権を再取得しない。`labels` / `ambiguous_label_ownership` で保留 |
| その状態で授業を Notion から外す | ラベルはユーザーのものとして残る（プレビューまで確認） |
| 取り消した後に授業が変わる | 新しい授業のラベルだけを付ける更新になり、旧ラベルは戻さない（プレビューまで確認） |

### 正式な仕様（2026-11-30 採用）

「Notion を正とする」「削除は所有権の取り消し」「授業が残れば付け直しを許す」「手動ラベルを変えない」「根拠なく所有権を取らない」「取り消しと付け直しを区別する」の各点は、合成テストの範囲で現行実装と一致した。レビューで、現行の挙動を授業ラベルの正式な仕様として採用した。製品コードの変更は不要である。

### 採用した仕様の既知の影響

- **Todoist 側の操作では授業ラベルを恒久的に外せない。** 外すには Notion で授業の関連を変える必要がある。外すたびに、取り消しと付け直しの2回の承認済み適用が要る。
- **手動で付け直すと保留が続く。** 取り消し後に同じ名前を手動で付けた行は、ラベルを外すか授業を外すまで保留になる。所有権を明示的に戻す操作はない。
- **取り消しがある間は、他の書き込みが後回しになる**（コードの確認。専用の試験はない）。`local_state` の適用は取り消しと基準の更新だけを行い、別の課題の作成や更新は次のプレビュー以降になる。
- **付け直しの候補は、取り消し時点の更新上限にも数える**（コードの確認。専用の試験はない）。上限を超える計画では、取り消しも適用されない。
- **未検証**：取り消す前にラベル名の大文字小文字だけを変えた場合と、Todoist でラベル自体の名前を変えた場合は、統合同期経路の試験も実環境の確認もない。

## 5. 手順と期待値

実施済みの手順を、次に使える形に直したもの。期待値は実装から導いた値で、実測は2節を参照する。**この節のコマンドは直した後の形で、構文を確認しただけで実行していない。** 実施時に使ったコマンドと同一とは限らない。

### 原則

- CLI はユーザーが実行する。1工程ずつ結果を確認して進む。共有する際は実際の ID を伏せる。
- 設定：`D:/assignment-manager/local/phase-3e/phase3e.json`。**開始時と終了時は `metadata`、`to_todoist`、`to_notion` をすべて false** にする。
- 書き込みを行う工程では `metadata` だけを true にする。`to_todoist` は D4 の完了階層保護の確認（b・e）の間だけ true にし、直後に false に戻す。`to_notion` は true にしない。
- 承認するのは `metadata` だけ。`complete-*` と `recover-*` は発行しない。Todoist でタスクを完了にしない。
- `--initialize`、`--migrate-state`、`--begin-restore`、`--cancel-restore`、`--recover` は使わない。
- 既存の紐付けは操作しない。変更・移動は専用の合成データだけに行う。完全削除とデータソース間の移動はしない。
- 他の端末や定期実行で同じ対象を同期しない。DB の複製は保管専用にする。
- 出力は `local/` 配下に保存し、Git と文書に貼らない。

### PowerShell の準備（Windows PowerShell 5.1 と PowerShell 7）

```powershell
Set-Location D:\assignment-manager
```

```powershell
cargo build --locked --offline
```

```powershell
[Console]::OutputEncoding = [Text.UTF8Encoding]::new()
$am = '.\target\debug\assignment-manager.exe'
$cfg = 'D:\assignment-manager\local\phase-3e\phase3e.json'
$out = 'D:\assignment-manager\local\phase-3e\5d'
New-Item -ItemType Directory -Force $out | Out-Null
```

状態ディレクトリを求める。表示されたパスが想定どおりかを確認する。

```powershell
$raw = (Get-Content $cfg -Raw -Encoding UTF8 | ConvertFrom-Json).state_directory
$stateDir = if ([IO.Path]::IsPathRooted($raw)) { $raw } else { Join-Path (Split-Path $cfg -Parent) $raw }
$stateDir
```

### 共通コマンド

**[STATUS]**（ローカルだけ。API と資格情報に触れない）

```powershell
& $am --config $cfg sync todoist --status --human | Tee-Object "$out\status.json"; "exit=$LASTEXITCODE"
```

**[PREVIEW]**（実 API の読み取り。資格情報ストアを使う）

```powershell
$p = & $am --config $cfg sync todoist --dry-run --show-plan | ConvertFrom-Json; "exit=$LASTEXITCODE"; $p | ConvertTo-Json -Depth 20 | Tee-Object "$out\preview.json"
```

**[HASH]**（読み取りだけの工程の前後で一致することを確認する）

```powershell
(Get-FileHash -LiteralPath "$stateDir\todoist-state.sqlite3").Hash
```

**[WRITE]**（1行ずつ実行する）

```powershell
& $am --config $cfg sync todoist --enable-writes --scope metadata
```

[STATUS] で `metadata_write` が `current`、他の5つが `missing` であることを確認し、[PREVIEW] を取り直す。ハッシュが承認前と同じで `can_apply: true` なら適用する。

```powershell
$reviewed = $p.plan_hash; & $am --config $cfg sync todoist --apply --expect-plan-hash $reviewed --human | Tee-Object "$out\apply.json"; "exit=$LASTEXITCODE"
```

適用の成否にかかわらず解除する。

```powershell
& $am --config $cfg sync todoist --disable-writes
```

[WRITE] の条件：`phase: new_writes`。対象がテスト用の ID と一致する。`create` と `update` の件数が工程の指定どおりで、書き込み対象がその工程の合成課題だけ。完了・復旧・基準変更の候補が0。上限の超過がない。承認前の不足は `metadata_write` だけ。

`phase: local_state` の計画には `--apply` を実行しない。基準の更新は承認なしでも保存される。保留を確認する工程でも `--apply` を実行しない。

### D0：初期確認とバックアップ

1. [STATUS]。期待：`status: ready`、`database: valid`、`schema_version: 2`、`pending: 0`、`restore_stop` なし、全承認 `missing`、方向はすべて false。紐付けと確定済み操作の件数を記録する。
2. プロセスと定期実行を確認する（何も表示されないことを期待する）。ロックを変更なしで調べる CLI 操作はないため、これは無稼働の原子的な証明ではない。

```powershell
Get-Process -Name 'assignment-manager*' -ErrorAction SilentlyContinue | Select-Object Id, ProcessName, StartTime
```

```powershell
Get-ScheduledTask | Where-Object { ($_.Actions.Execute + ' ' + $_.Actions.Arguments) -match 'assignment|phase3e' } | Select-Object TaskName, State
```

3. 状態ディレクトリのファイル名を確認する。`todoist-state.sqlite3-journal`、`-wal`、`-shm`、`todoist-restore-stop.v1.json` があれば中止し、手で削除しない。`todoist-state.lock` の存在は保持を意味しない。

```powershell
Get-ChildItem -LiteralPath $stateDir -Force | Select-Object Name, Length, LastWriteTime
```

4. DB と設定を新しい名前で複製する（[バックアップ手順](TODOIST-STATE-RECOVERY.md#バックアップ)）。`Copy` の第3引数 `$false` により上書きしない。

```powershell
$backupDir = "$out\backup"; New-Item -ItemType Directory -Force $backupDir | Out-Null; $stamp = Get-Date -Format yyyyMMdd-HHmmss; $backup = "$backupDir\todoist-state.before-5d.$stamp.sqlite3"
```

```powershell
$before = (Get-FileHash -LiteralPath "$stateDir\todoist-state.sqlite3").Hash; [IO.File]::Copy("$stateDir\todoist-state.sqlite3", $backup, $false); [IO.File]::Copy($cfg, "$backupDir\phase3e.before-5d.$stamp.json", $false); $after = (Get-FileHash -LiteralPath "$stateDir\todoist-state.sqlite3").Hash; "source_unchanged=$($before -eq $after)"; "copy_matches=$((Get-FileHash -LiteralPath $backup).Hash -eq $after)"
```

5. 両方 `True` を確認する。複製は開かず、稼働させず、この手順で復元に使わない。
6. `metadata` だけを true にし、[HASH] → [PREVIEW] → [HASH]。期待：`phase: unchanged`、候補0、`held: 0`。

### D1〜D6

専用の合成データ：授業1件、課題4件（手動値の保護、階層、移動、ゴミ箱）。授業は最初の課題にだけ設定し、課題は未完了、期限・優先度・提出 URL は空にする。作成は1件ずつ、[PREVIEW]（`create: 1`）→ [WRITE] → [PREVIEW]（`unchanged`）で行う。

下の `unchanged` は、既存の紐付けが1件の状態から始めた場合の件数。

| 工程 | 操作 | 期待する [PREVIEW] | 復元後・終了時 |
| --- | --- | --- | --- |
| D1 | 同名の手動タスクと、対象ページへのリンクを持つ手動タスクを用意して1件目を作成 | `create: 1`。手動タスクは `entries` に現れない | `unchanged: 2` |
| D2 | 手動ラベルと手動の説明を追加し、Notion のタイトルを変更して適用 | `update: 1`、`content` だけ | `unchanged: 2` |
| D3-a〜c | タイトル変更／管理リンクの重複／管理リンクの変更。1つずつ戻す | `MetadataFields` と `todoist_edited`／`ambiguous_description` | `unchanged: 2`、`held: 0` |
| D3-d | 管理している授業ラベルを外す。**適用しない**。同じ名前で戻す | `local_state`、取り消し1件、`update: 1`、`can_apply: false` | `label_revocations` 空、`unchanged: 2`、`held: 0` |
| D4 | 2件目を作成。2節 D4 の a〜f の順に操作。手動タスクは削除せず、移動して再利用する | a `has_subtasks`、b `HasChildren`、d `subtask`、e `HasParent`、`complete_todoist: 0` | c・f とも `unchanged: 3`、`held: 0` |
| D5 | 3件目を作成。移動先プロジェクトへ移し、元へ戻す | `TodoistObservation`、`OutOfScope: Moved`、候補0 | 同じ `task_id`、`unchanged: 4` |
| D6 | 4件目を作成。ページをゴミ箱へ移し、復元する | `NotionObservation`、`Unknown: Missing`、候補0、他は `unchanged: 4` | 同じ `page_id` と `task_id`、`unchanged: 5` |

D3、D4 の階層確認、D5・D6 の移動中は書き込み0で、[HASH] が不変であること。D4 の b・e では、`to_todoist` を true にする前に承認がすべて `missing` であることを確認し、確認の直後に false に戻して Notion を未着手に戻す。

アプリの書き込み総量は Todoist 5件（作成4、更新1）、Notion 0件。

### D7：実施しない

完全削除とデータソース間の移動は、解除できない保留が残るため、このテスト環境では行わない。必要なら使い捨ての専用環境で別に検証する。

### D8：終了処理（中止した場合も実行する）

1. `--disable-writes` を実行する。

```powershell
& $am --config $cfg sync todoist --disable-writes
```

2. 方向設定を `metadata`、`to_todoist`、`to_notion` すべて false に戻す。
3. [STATUS] → [HASH] → [PREVIEW] → [HASH]。期待：全承認 `missing`、`pending: 0`、紐付けは D0 +4、`unchanged: 5`、`held: 0`、候補0、ハッシュ一致。
4. 検証用のページと紐付け済みタスクは保持する。

### 中止条件

終了コード1、4、5や想定外の2・3・6／`pending` が0でない、`phase: recovery`、`isolation`／`state_journal_recovery_required`、`restore_stop`、`scope_mismatch`、`state_*`／合成データ以外が候補や保留に現れる／書き込み件数の超過／手動の値の変化／対象プロジェクトの共有・公開、ID の不一致／復元しても `unchanged` に戻らない。中止したら D8 の1・2を行い、出力と DB を保全する。自分で復旧しない。

## 6. 未検証事項と限界

- 紐付け済みタスクの完全削除、データソース間の移動、ページの完全削除（通常 CLI の実環境。合成テストのみ）。
- 所有権の取り消しの適用、ラベルの付け直し、その後の所有権（実環境。合成テストのみ）。
- 手動の親子が完了している場合、セクション、繰り返しタスク、ワークスペース間の移動、権限の剥奪。
- 各工程は1回の観測で、並行編集、反映遅延、長期の保持には一般化しない。直前の再照合から書き込みまでの競合窓は確認していない。
- 実環境の記録はユーザーの報告に基づく。出力ファイルを作業エージェントは照合していない。
