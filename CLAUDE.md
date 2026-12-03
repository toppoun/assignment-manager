# Claude Code 向け補足

共通のルールは [AGENTS.md](AGENTS.md)、現在の進捗は [docs/HANDOFF.md](docs/HANDOFF.md) に従う。ここには Claude Code 固有の補足だけを置く。

- Windows 11 での検証には PowerShell または Git Bash を使う。CLI の検証コマンドは [README の Checks](README.md#checks) を参照する。
- 実 API・実資格情報に触れるコマンド（実設定での `credentials set` や `sync recurring`、`--ignored` の実環境テスト）は実行前にユーザーの承認を得る。
- 長時間の `cargo test` はバックグラウンドで実行し、結果の件数（成功・失敗・ignored）をそのまま報告する。
- 各工程の完了時は報告してレビューを待つ。commit などの Git 操作は指示があるまで行わない。
