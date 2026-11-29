# Todoist 同期 CLI

Notion の課題を、設定した個人用 Todoist プロジェクトに作成・更新する手動運用です。Notion には Reader を使用します。大学 LMS、VPN、ブラウザ、本番 LMS 用の状態 DB は不要です。

## 設定

Todoist 同期専用の JSON を `--config` で明示します。以下の ID はすべて合成値です。実行には対象のデータソースとプロジェクト、Notion スキーマから確認した ID が必要です。

```json
{
  "notion": {
    "assignments_data_source_id": "00000000-0000-4000-8000-000000000001",
    "courses_data_source_id": "00000000-0000-4000-8000-000000000003",
    "properties": {
      "title": "title",
      "deadline": "synthetic_due",
      "course": "synthetic_course",
      "submission_url": "synthetic_url",
      "sync_key": "synthetic_sync",
      "source": "synthetic_source"
    }
  },
  "assignment_read_properties": {
    "status": "synthetic_status",
    "priority": "synthetic_priority",
    "notes": "synthetic_notes",
    "completed_status_ids": ["synthetic_done"],
    "incomplete_status_ids": ["synthetic_open"]
  },
  "todoist_account_id": "SyntheticAccount",
  "todoist_project_id": "SyntheticProject",
  "state_directory": "synthetic-todoist-state",
  "limits": { "create": 2, "update": 2 },
  "mapping": {
    "priority_by_option_id": { "synthetic_high": 4 },
    "empty_priority": null,
    "allow_due_clear": false
  },
  "management": {
    "title": "single_course_prefix",
    "labels": "preserve_manual",
    "description": "notion_link_only"
  }
}
```

相対の保存先は設定ファイルの親ディレクトリを基準に解決します。状態・優先度の変換には選択肢 ID を使います。授業名を一つだけ解決できる場合にタイトルへ付与し、手動ラベル・説明を保持します。説明へ追加するのは管理用の Notion リンクです。メモと提出URLは転送しません。

## 資格情報と初期化

ターミナルから次を実行します。トークン入力は非表示です。既に同じデータソースの Notion Reader を登録済みなら、その資格情報を使用できます。Todoist トークンは登録時に実際のアカウント ID を照合します。Windows では Credential Manager に保存し、macOS では既存の Keychain アダプターを使用します。

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --set-notion-reader
assignment-manager --config .\todoist.synthetic.json credentials set todoist
assignment-manager --config .\todoist.synthetic.json sync todoist --initialize
assignment-manager --config .\todoist.synthetic.json sync todoist --status
```

初期化は両サービスの対象と読み取り結果を確認してから行います。既存 DB は上書きせず、通常のコマンドも欠損した DB を自動作成しません。状態確認はローカルの有効性、紐付け、操作状態、承認状態だけを読みます。初期化直後の書き込み承認は `missing` です。

## プレビューと手動適用

```powershell
assignment-manager --config .\todoist.synthetic.json sync todoist --dry-run
assignment-manager --config .\todoist.synthetic.json sync todoist --dry-run --show-plan
assignment-manager --config .\todoist.synthetic.json sync todoist --enable-writes
assignment-manager --config .\todoist.synthetic.json sync todoist --dry-run --show-plan
assignment-manager --config .\todoist.synthetic.json sync todoist --apply --expect-plan-hash $reviewedTodoistPlanHash
assignment-manager --config .\todoist.synthetic.json sync todoist --disable-writes
```

`--enable-writes` では対象、作成・更新上限、期限クリアの設定を確認し、対話端末で `ENABLE` と入力します。承認はDBと別の `todoist-write-approval.v1.json` に保存されます。対象、ポリシー、上限、DBの正規パスとファイル作成時刻に結び付きます。設定変更で承認が古くなった場合は、内容を再確認してから有効化します。

プロジェクトの公開判定を更新した版では、旧ポリシーの書き込み承認は `stale` になります。今後書き込む場合は対象を再確認し、承認とプレビューを取り直してください。プレビューのハッシュは判定ポリシーの版も含めて計算されます。

`--show-plan` では変更内容、保留理由、復旧候補を確認できます。手動説明の本文は、認証用URLなどを含み得るため表示から省きます。適用には確認した `plan_hash` の完全な値を渡します。書き込みロックの下で取得し直した計画と一致しない場合は、ローカルの紐付け・管理値・操作意図も変更せず停止します。NotionやTodoistの外部操作が、再照合と送信の間に行われる可能性は残ります。

`phase: "recovery"` のハッシュは、表示された復旧送信と読み戻しに対して有効です。復旧後は `repreview_required: true` が返ります。新規操作を進めるには、復旧後の状態で改めてプレビューし、新しいハッシュを確認してください。復旧の再送も承認・上限の対象です。対象や期待値を確認できない操作、期限を過ぎた操作は保留されます。

## JSON と終了コード

各実行結果は標準出力に1行の JSON で出力します。設定を読み込む前の引数エラーは、既存 CLI と同じく標準エラー出力に診断を出します。適用結果の例です。

```json
{"version":1,"status":"partial","error":"operation_needs_recovery","repreview_required":false,"counts":{"planned_create":1,"planned_update":0,"sent":1,"remote_succeeded":1,"confirmed":0,"rejected":0,"unknown":0,"recovered":0,"held":1,"held_fields":0}}
```

| 終了コード | 意味 |
|---:|---|
| 0 | 成功または変更なし。復旧後は `repreview_required` も確認 |
| 1 | 取得・通信・保存などの失敗 |
| 2 | 引数・設定・承認・ハッシュ・上限などによるブロック |
| 3 | 部分成功 |
| 4 | Writer ロック競合 |
| 5 | 結果不明の操作あり |
| 6 | 手動確認が必要 |

確認済み件数は読み戻しまで完了した操作の数です。リモート成功だけ記録されている操作は次回の復旧対象になります。

## 障害復旧とバックアップ

1. 書き込みを停止し、`--disable-writes` で承認を解除します。状態 DB が開けない場合は、全プロセスを停止した状態で承認ファイルを隔離します。
2. [復旧手順](TODOIST-STATE-RECOVERY.md) に沿って、全接続を閉じたDBを保全・復元します。承認ファイルはバックアップから復元しません。可能な限り復元先には別ディレクトリを使います。
3. 確認できる各リモート操作をバックアップ時点以降まで照合し、紐付けと未解決操作を確認します。判断できない操作を別UUIDで作成し直すと重複する可能性があります。
4. 照合が完了し、同期対象と今後の変更を確認できた時点で、対話的に書き込みを再承認します。新しいプレビューのハッシュを使用します。

同じパスに古い内容を上書きすると、OSが作成時刻を保持する場合があります。CLIだけで古いDBへの巻き戻りを完全には検出できません。既存承認の解除と再承認は復元手順に含めます。初版は1 Todoistアカウントにつき1つの稼働StateStoreを使います。別マシン・別ディレクトリ間の排他はありません。

## Phase 3E の確認項目

明示的に許可された検証環境で、Reader 権限と列ID、TodoistアカウントIDと個人用プロジェクト、少量の作成・更新と読み戻し、適用後の変更0件を確認します。続けて、ラベル名の正規化、期限クリアの応答と読み戻し、通信障害後の復旧、バックアップからの再開手順を確認します。期限クリアは検証が終わるまで無効にします。
