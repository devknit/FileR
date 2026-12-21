"""Generates locales/en.json and locales/ja.json from one bilingual table so
both catalogs always have exactly the same keys. Run from the repo root."""
import json

T = {}


def t(k, en, ja):
    T[k] = (en, ja)


t("_language_name", "English", "日本語")
t("format.date", "%Y/%m/%d", "%Y/%m/%d")
t("format.datetime", "{date} ({weekday}) {time}", "{date} ({weekday}) {time}")
for i, (en, ja) in enumerate(zip(["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"], ["日", "月", "火", "水", "木", "金", "土"])):
    t(f"weekday.{i}", en, ja)
t("type.folder", "File folder", "ファイル フォルダー")
t("type.file", "File", "ファイル")
t("type.ext_file", "{ext} File", "{ext} ファイル")
t("type.drive", "Drive", "ドライブ")
t("place.this_pc", "This PC", "PC")
t("taskbar.new_window", "New Window", "新しいウィンドウ")
t("explorer_menu.label", "Open in FileR", "FileR で開く")
t("explorer_menu.added", "Added Open in FileR to the Explorer menu.", "エクスプローラーのメニューに「FileR で開く」を追加しました。")
t("explorer_menu.removed", "Removed Open in FileR from the Explorer menu.", "エクスプローラーのメニューから「FileR で開く」を削除しました。")
t("explorer_menu.failed", "Could not change the Explorer menu: {error}", "エクスプローラーのメニューを変更できませんでした: {error}")
t("place.desktop", "Desktop", "デスクトップ")
t("place.documents", "Documents", "ドキュメント")
t("place.downloads", "Downloads", "ダウンロード")
t("place.pictures", "Pictures", "ピクチャ")
t("place.music", "Music", "ミュージック")
t("place.videos", "Videos", "ビデオ")
t("place.recycle_bin", "Recycle Bin", "ごみ箱")
t("place.favorites", "Favorites", "お気に入り")
t("drive.local", "Local Disk", "ローカル ディスク")
t("drive.removable", "Removable Disk", "リムーバブル ディスク")
t("drive.network", "Network Drive", "ネットワーク ドライブ")
t("drive.cdrom", "CD/DVD Drive", "CD/DVD ドライブ")
t("drive.space", "{free} free of {total}", "空き {free} / 合計 {total}")
t("col.name", "Name", "名前")
t("col.type", "Type", "種類")
t("col.modified", "Date Modified", "更新日時")
t("col.folders", "Folders", "フォルダー")
t("col.files", "Files", "ファイル")
t("col.size", "Size", "サイズ")
t("col.created", "Date Created", "作成日時")
t("col.accessed", "Date Accessed", "アクセス日時")
t("col.volume_usage", "Volume Usage", "ボリューム使用率")
t("col.folder_usage", "Folder Usage", "フォルダー使用率")
t("col.total_items", "Total Items", "合計項目数")
t("col.empty1", "Empty 1", "空 1")
t("col.empty2", "Empty 2", "空 2")
t("col.empty3", "Empty 3", "空 3")
t("col.empty4", "Empty 4", "空 4")
t("colmenu.shift_left", "Shift Column Left", "列を左へ移動")
t("colmenu.shift_right", "Shift Column Right", "列を右へ移動")
t("colmenu.fit", "Size Column To Fit", "列の幅を合わせる")
t("colmenu.close", "Close Column", "列を閉じる")
t("colmenu.restore_default", "Restore Default Columns", "既定の列に戻す")
t("colmenu.restore_factory", "Restore Factory Columns", "出荷時の列に戻す")
t("bookmarks.new_folder", "New Folder", "新しいフォルダー")
t("bookmarks.rename_folder", "Rename", "名前の変更")
t("bookmarks.rename", "Rename", "名前の変更")
t("bookmarks.edit", "Edit...", "編集...")
t("bookmarks.edit_title", "Edit Bookmark", "ブックマークの編集")
t("bookmarks.edit_name", "Name shown (empty: its own name)", "表示名（空欄なら元の名前）")
t("bookmarks.edit_name_note", "Only the name in the sidebar changes; the folder or file keeps its own.", "サイドバーの表示だけが変わり、実際のフォルダー名・ファイル名は変わりません。")
t("bookmarks.edit_path", "Path", "パス")
t("bookmarks.edit_args", "Command-line arguments (files only)", "コマンドライン引数（ファイルのみ）")
t("bookmarks.edit_args_hint", "Passed when the file is opened", "ファイルを開くときに渡します")
t("bookmarks.edit_no_path", "Enter a path.", "パスを入力してください。")
t("bookmarks.remove_folder", "Delete Folder", "フォルダーを削除")
t("bookmarks.unwrap_folder", "Delete Folder, Keep Bookmarks", "フォルダーだけ削除（中身は残す）")
t("sidebar.menu_items", "Show in {name}", "{name}に表示する項目")
t("sidebar.menu_sections", "Sidebar Sections", "サイドバーのセクション")
t("sidebar.menu_tree", "Show in Sidebar", "サイドバーに表示する項目")
t("view.default_set", "This view is now the default", "現在の表示を既定に設定しました")
t("view.default_reset", "Folders without a view of their own are shown as out of the box again", "表示を変えていないフォルダーを、工場出荷時の表示に戻しました")
t("palette.nav_back", "Back", "戻る")
t("palette.loading", "Loading...", "読み込み中...")
t("place.linux", "Linux", "Linux")
t("place.network", "Network", "ネットワーク")
t("job.cancel_item", "Cancel this item", "この項目をキャンセル")
t("job.items", "Show the items", "項目を表示")
t("job.and_cancelled", " ({count} cancelled)", "（{count} 項目はキャンセル）")
t("job.and_skipped", " ({count} skipped)", "（{count} 項目はスキップ）")
t("job.skipped", "Skipped {count} items", "{count} 項目をスキップしました")
t("clash.title", "An item with this name already exists", "同じ名前の項目があります")
t("clash.file", "\"{name}\" already exists in \"{dir}\".", "「{name}」は「{dir}」に既にあります。")
t("clash.folder", "The folder \"{name}\" already exists in \"{dir}\". Merging puts the contents into it; items with the same name are asked about.", "フォルダー「{name}」は「{dir}」に既にあります。統合すると中身をそのフォルダーに入れ、同じ名前の項目はあらためて確認します。")
t("clash.other_kind", "\"{dir}\" already has an item named \"{name}\" of another kind (a file and a folder), which cannot be overwritten.", "「{dir}」には、種類の違う（ファイルとフォルダー）同じ名前の項目「{name}」があるため、上書きできません。")
t("clash.chosen", "\"{name}\" is to go into \"{dir}\" with the same name as \"{other}\", another of the chosen items.", "「{name}」は、「{dir}」で、選んだ項目のうち「{other}」と名前が重なります。")
t("clash.chosen_folder", "The folder \"{name}\" is to go into \"{dir}\" with the same name as \"{other}\", another of the chosen items. Merging puts the contents of both into one folder; items with the same name are asked about.", "フォルダー「{name}」は、「{dir}」で、選んだ項目のうち「{other}」と名前が重なります。統合すると両方の中身を 1 つのフォルダーに入れ、同じ名前の項目はあらためて確認します。")
t("clash.chosen_other_kind", "\"{name}\" is to go into \"{dir}\" with the same name as \"{other}\", another of the chosen items, of another kind (a file and a folder), which cannot be overwritten.", "「{name}」は、「{dir}」で、選んだ項目のうち種類の違う（ファイルとフォルダー）「{other}」と名前が重なるため、上書きできません。")
t("clash.chosen_item", "Chosen item of the same name", "名前が重なる選んだ項目")
t("clash.source", "Pasting", "貼り付ける項目")
t("clash.existing", "Already there", "既存の項目")
t("clash.all", "Do the same for the rest", "残りもすべて同じようにする")
t("clash.overwrite", "Overwrite", "上書き")
t("clash.merge", "Merge", "統合")
t("clash.keep_both", "Keep both", "両方残す")
t("clash.skip", "Skip", "スキップ")
t("busy.copy_from", "Source", "コピー元")
t("busy.move_from", "Moving", "移動元")
t("busy.removing", "Removing", "削除中")
t("busy.done", "Done", "完了")
t("busy.cancelled", "Cancelled", "キャンセル")
t("busy.failed", "Failed", "失敗")
t("job.items_none", "Finishing...", "仕上げています...")
t("panel.searching_network", "Looking for computers and devices on the network...", "ネットワーク上のコンピューターと機器を探しています...")
t("palette.nav_forward", "Forward", "進む")
t("palette.nav_up", "Up a Folder", "1 つ上のフォルダー")
t("fv.cleared", "Removed the saved view settings of all folders", "すべてのフォルダーの保存された表示設定を削除しました")
t("view.details", "Details", "詳細")
t("view.tree", "Tree", "ツリー")
t("view.list", "List", "一覧")
t("view.medium", "M Icons", "中アイコン")
t("view.large", "L Icons", "大アイコン")
t("view.xl", "XL Icons", "特大アイコン")
t("sidebar.filter", "Filter Quick Access...", "クイック アクセスを絞り込み...")
t("sidebar.recents", "Recents", "最近使った項目")
t("sidebar.bookmarks", "Bookmarks", "ブックマーク")
t("sidebar.storage", "Storage", "ストレージ")
t("sidebar.places", "Places", "場所")
t("sidebar.remove_bookmark", "Remove bookmark", "ブックマークを削除")
t("toolbar.history", "History", "履歴")
t("filter.hint", "Filter {count} files...", "{count} 件を絞り込み...")
t("filter.clear", "Clear filter", "フィルターを解除")
t("filter.select_matches", "Select all matches", "一致した項目をすべて選択")
t("filter.types", "Filter by type", "種類で絞り込み")
t("bottom.zoom", "Content zoom (click for views, drag to change)", "表示の拡大率 (クリックで表示切替、ドラッグで変更)")
t("bottom.cmd", "Cmd: {name}", "コマンド: {name}")
t("bottom.folders_listed", "Folders are listed.", "フォルダーを表示しています。")
t("bottom.folders_hidden", "Folders are not listed.", "フォルダーを表示していません。")
t("bottom.files_listed", "Files are listed.", "ファイルを表示しています。")
t("bottom.files_hidden", "Files are not listed.", "ファイルを表示していません。")
t("bottom.excluding_hidden", "Excluding system and hidden files.", "システムファイルと隠しファイルは除きます。")
t("status.loading", "Loading…", "読み込み中…")
t("status.items", "{count} items", "{count} 個の項目")
t("status.selected", "{count} selected", "{count} 個を選択")
t("status.copied", "Copied {count} items", "{count} 個の項目をコピーしました")
t("status.cut", "Cut {count} items", "{count} 個の項目を切り取りました")
t("status.copied_in_filer", 'Copied {count} items for FileR alone: "{name}" ends in a period or a space, so other apps would take it for another item', "{count} 個の項目を FileR の中だけにコピーしました。「{name}」は名前の末尾がピリオドか空白のため、ほかのアプリでは別の項目として扱われます")
t("status.cut_in_filer", 'Cut {count} items for FileR alone: "{name}" ends in a period or a space, so other apps would take it for another item', "{count} 個の項目を FileR の中だけで切り取りました。「{name}」は名前の末尾がピリオドか空白のため、ほかのアプリでは別の項目として扱われます")
t("status.copied_in_filer_device", 'Copied {count} items for FileR alone: "{name}" is a name Windows keeps for a device, so other apps can\'t take it for the item', "{count} 個の項目を FileR の中だけにコピーしました。「{name}」は Windows がデバイス用に予約している名前のため、ほかのアプリではその項目として扱えません")
t("status.cut_in_filer_device", 'Cut {count} items for FileR alone: "{name}" is a name Windows keeps for a device, so other apps can\'t take it for the item', "{count} 個の項目を FileR の中だけで切り取りました。「{name}」は Windows がデバイス用に予約している名前のため、ほかのアプリではその項目として扱えません")
t("status.clipboard_empty", "There are no files on the clipboard", "クリップボードにファイルがありません")
t("status.clipboard_failed", "Could not put the files on the clipboard (another app may be using it)", "クリップボードに書き込めませんでした（ほかのアプリが使用中の可能性があります）")
t("status.checking", "Checking {place}… (Esc to cancel)", "{place} を確認しています…（Esc で取り消し）")
t("status.checking_link", "Checking where {name} leads… (Esc to cancel)", "{name} のリンク先を確認しています…（Esc で取り消し）")
t("status.checking_wait", "Checking {place}…", "{place} を確認しています…")
t("status.path_copied", "Copied {count} paths", "{count} 件のパスをコピーしました")
t("palette.commands", "Select a command...", "コマンドを選択...")
t("palette.goto", "Open or expand a folder...", "フォルダーを開くか展開...")
t("palette.options", "Select an option...", "オプションを選択...")
t("palette.context", "Select a system command...", "システム コマンドを選択...")
t("palette.no_results", "No results", "該当なし")
t("hint.navigate", "to navigate", "で移動")
t("hint.use", "to use", "で実行")
t("hint.dismiss", "to dismiss", "で閉じる")
t("hint.expand", "to expand", "で展開")
t("hint.open_in_panel", "to open in panel", "でパネルに開く")
t("hint.change", "to change", "で変更")
t("dropdown.no_subfolders", "(no subfolders)", "(サブフォルダーなし)")
t("dropdown.all_types", "All types", "すべての種類")
t("dropdown.no_recents", "(no recent items)", "(最近使った項目はありません)")
t("closed.menu", "Recently Closed", "最近閉じたタブ")
t("closed.window", "Window ({count} tabs)", "ウィンドウ（タブ {count} 個）")
t("closed.restore_window", "Restore Window", "ウィンドウを復元")
t("closed.gone", "{name} is no longer there.", "{name} が見つかりません。")
t("closed.window_gone", "None of the window's folders is there any more.", "ウィンドウのフォルダーがどれも見つかりません。")
t("inspector.close", "Close inspector", "インスペクターを閉じる")
t("inspector.right", "Inspector on the right", "インスペクターを右に表示")
t("inspector.below", "Inspector below", "インスペクターを下に表示")
t("inspector.line_numbers", "Line numbers", "行番号")
t("inspector.wrap", "Wrap lines", "行の折り返し")
t("inspector.fit", "Fit to view", "全体を表示")
t("inspector.actual_size", "Actual size", "実際のサイズ")
t("inspector.none", "Nothing to inspect", "表示する項目がありません")
t("inspector.cannot_read_again", "Cannot read again", "読み直せません")
t("inspector.cannot_read_again_tip", "Tried again now and then. F5 reads it again now.", "ときどき読み直します。F5 ですぐに読み直します。")
t("inspector.items", "{count} items", "{count} 項目")
t("inspector.lines", "{count} lines", "{count} 行")
t("inspector.truncated", "(beginning only)", "(先頭のみ)")
t("inspector.filter_lines", "Filter {count} lines...", "{count} 行を絞り込み...")
t("inspector.image_options", "How the image is shown", "画像の表示方法")
t("edit.undo", "Undo", "元に戻す")
t("edit.cut", "Cut", "切り取り")
t("edit.copy", "Copy", "コピー")
t("edit.paste", "Paste", "貼り付け")
t("edit.delete", "Delete", "削除")
t("edit.select_all", "Select all", "すべて選択")
t("inspector.channel_red", "Red", "Red")
t("inspector.channel_green", "Green", "Green")
t("inspector.channel_blue", "Blue", "Blue")
t("inspector.channel_alpha", "Alpha", "Alpha")
t("inspector.markdown_preview", "Markdown preview", "Markdown のプレビュー")
t("inspector.markdown_theme", "Theme", "テーマ")
t("inspector.table", "Show as table", "表で表示")
t("inspector.svg_picture", "Show as picture", "絵で表示")
t("inspector.picture_too_heavy", "Too large or complex to show as a picture", "大きすぎるか複雑すぎるため、絵として表示できません")
t("inspector.picture_too_slow", "Not shown as a picture: drawing it took longer than {seconds} seconds", "描くのに {seconds} 秒を超えたため、絵として表示するのをやめました")
t("inspector.picture_no_worker", "Could not start drawing the picture: {error}", "絵を描く処理を開始できませんでした: {error}")
t("inspector.picture_after_restart", "FileR has been updated: restart it to show this as a picture", "FileR を更新したため、再起動するまで絵として表示できません")
t("inspector.page", "{page} / {count}", "{page} / {count}")
t("inspector.prev_page", "Previous Page (Ctrl+PageUp)", "前のページ（Ctrl+PageUp）")
t("inspector.next_page", "Next Page (Ctrl+PageDown)", "次のページ（Ctrl+PageDown）")
t("inspector.picture_out_of_memory", "Not shown: drawing it needs more memory than {limit} (Preview Memory in the options)", "描くのに {limit} より多くのメモリーが要るため、表示できません（オプションの「プレビューのメモリー」で変えられます）")
t("inspector.pdf_broken", "Not shown: the PDF is broken, or in a form Windows cannot read", "PDF が壊れているか、Windows で読めない形式のため、表示できません")
t("inspector.pdf_encrypted", "Not shown: the PDF is protected by a password", "パスワードで保護された PDF のため、表示できません")
t("inspector.pdf_unread", "Not shown: the file could not be read (it may have been changed or moved)", "ファイルを読めなかったため、表示できません（変更または移動されたおそれがあります）")
t("inspector.not_pdf", "Not shown: this is not a PDF", "PDF ではないため、表示できません")
t("inspector.ps_no_thumbnail", "Not shown: an Illustrator file of version 8 or earlier, holding no thumbnail", "Illustrator 8 以前の形式で、サムネイルを含まないため、表示できません")
t("inspector.thumbnail_ps", "Thumbnail (Illustrator 8 format)", "サムネイル（Illustrator 8 形式）")
t("inspector.thumbnail_postscript", "Thumbnail (PostScript format)", "サムネイル（PostScript 形式）")
t("inspector.postscript_no_thumbnail", "Not shown: a PostScript file holding no thumbnail", "サムネイルを含まない PostScript 形式のため、表示できません")
t("inspector.thumbnail_for", "Thumbnail ({why})", "サムネイル（{why}）")
t("inspector.thumbnail_too_heavy", "too heavy to draw", "重すぎて描けません")
t("inspector.thumbnail_out_of_memory", "{limit} of memory is not enough to draw it", "メモリーが {limit} では足りません")
t("inspector.thumbnail_too_slow", "not drawn in time", "時間内に描けません")
t("inspector.thumbnail_broken", "the PDF is broken", "PDF が壊れています")
t("inspector.thumbnail_encrypted", "password protected", "パスワードで保護されています")
t("inspector.thumbnail_no_worker", "could not start drawing it: {error}", "描く処理を開始できません: {error}")
t("inspector.thumbnail_after_restart", "FileR was updated: restart it to draw this", "FileR を更新したため、再起動するまで描けません")
t("inspector.thumbnail_unread", "the file could not be read", "ファイルを読めませんでした")
t("inspector.not_psd", "Not shown: this is not a Photoshop file", "Photoshop のファイルではないため、表示できません")
t("inspector.psd_broken", "Not shown: the Photoshop file is broken", "Photoshop のファイルが壊れているため、表示できません")
t("inspector.thumbnail_psd_broken", "the file is broken", "ファイルが壊れています")
t("inspector.psd_not_merged", "Not shown: saved with Maximize Compatibility off, it holds neither a merged image nor a thumbnail", "「互換性を優先」をオフにして保存されたため、表示できる画像（合成画像・サムネイル）を含みません")
t("inspector.thumbnail_not_merged", "saved with Maximize Compatibility off", "「互換性を優先」をオフにして保存されています")
t("inspector.psd_multichannel", "Not shown: a multichannel image", "マルチチャンネルの画像のため、表示できません")
t("inspector.thumbnail_multichannel", "a multichannel image", "マルチチャンネルの画像です")
t("inspector.psd_unknown", "Not shown: a color mode, bit depth or compression FileR does not draw", "FileR が描けないカラーモード・ビット数・圧縮のため、表示できません")
t("inspector.thumbnail_psd_unknown", "in a form FileR does not draw", "FileR が描けない形式です")
t("inspector.thumbnail_video_unsupported", "in a form Windows cannot read", "Windows で読めない形式です")
t("inspector.thumbnail_video_broken", "its picture could not be read", "映像を読めませんでした")
t("inspector.play", "Play", "再生")
t("inspector.pause", "Pause", "一時停止")
t("inspector.stop", "Stop", "停止")
t("inspector.mute", "Mute", "ミュート")
t("inspector.unmute", "Unmute", "ミュートを解除")
t("inspector.volume", "Volume", "音量")
t("inspector.play_stopped", "Not played: {why}", "再生できません: {why}")
t("inspector.play_unsupported", "in a form Windows cannot play", "Windows で再生できない形式です")
t("inspector.play_broken", "its picture or sound could not be read", "映像または音声を読めませんでした")
t("inspector.play_too_heavy", "too heavy to play", "重すぎて再生できません")
t("inspector.play_no_worker", "could not start playing it: {error}", "再生する処理を開始できません: {error}")
t("inspector.play_after_restart", "FileR was updated: restart it to play this", "FileR を更新したため、再起動するまで再生できません")
t("inspector.psd_duotone", "Duotone, shown in grayscale", "ダブルトーン（グレースケールで表示）")
t("inspector.psd_cmyk_no_profile", "CMYK with no profile: colors approximate", "CMYK（プロファイルなし。色は目安）")
t("inspector.row_numbers", "Row numbers", "行番号")
t("inspector.rows", "{count} rows", "{count} 行")
t("inspector.columns", "{count} columns", "{count} 列")
t("inspector.filter_rows", "Filter {count} rows...", "{count} 行を絞り込み...")
t("markdown.auto", "Auto", "自動")
t("inspector.nearest", "Nearest", "Nearest")
t("inspector.bilinear", "Bilinear", "Bilinear")
t("inspector.outline", "Outline", "縁取り")
t("inspector.outline_tip", "Draw a line around the image (not part of the image)", "画像の周りに線を描く（画像には含まれません）")
t("newfolder.name", "New folder", "新しいフォルダー")
t("job.copied", "Copied {count} items", "{count} 項目をコピーしました")
t("place.gdrive", "Google Drive", "Google Drive")
t("gdrive.not_installed", "Google Drive needs Google Drive for desktop, Google's app that shows Google Drive as a drive. Install it, then sign in with your Google account.", "Google Drive を使うには、Google の公式アプリ「Google Drive for desktop」が必要です。このアプリが Google Drive をドライブとして見せます。インストールしてから、Google アカウントでサインインしてください。")
t("gdrive.install_winget", "Install with winget", "winget でインストール")
t("gdrive.download_page", "Open Download Page", "ダウンロード ページを開く")
t("gdrive.not_running", "Google Drive for desktop is installed but not running. Start it?", "Google Drive for desktop はインストールされていますが、起動していません。起動しますか？")
t("gdrive.launch", "Start", "起動する")
t("gdrive.close", "Close", "閉じる")
t("gdrive.installing", "winget is installing Google Drive for desktop in the console window. When it is done, sign in with your Google account.", "コンソールで winget が Google Drive for desktop をインストールしています。終わったら、Google アカウントでサインインしてください。")
t("gdrive.launched", "Started Google Drive for desktop. Its drive appears once it is ready.", "Google Drive for desktop を起動しました。準備ができるとドライブが表示されます。")
t("gdrive.no_drive", "Google Drive for desktop is running, but its drive is not there (it may be starting, quitting or not signed in). Try again in a moment.", "Google Drive for desktop は起動していますが、ドライブがありません（起動・終了の途中か、サインインしていない可能性があります）。少し待ってからもう一度お試しください。")
t("gdrive.opened", "Opened Google Drive for desktop.", "Google Drive for desktop を開きました。")
t("gdrive.uninstall_confirm", "Uninstall Google Drive for desktop? Its drive goes away. Files that were only on this PC and not yet uploaded may be lost.", "Google Drive for desktop をアンインストールしますか？ ドライブは表示されなくなります。この PC にだけあって、まだアップロードされていないファイルは失われるおそれがあります。")
t("gdrive.uninstall", "Uninstall", "アンインストール")
t("gdrive.uninstalling", "winget is uninstalling Google Drive for desktop in the console window.", "コンソールで winget が Google Drive for desktop をアンインストールしています。")
t("gdrive.not_installed_short", "Google Drive for desktop is not installed.", "Google Drive for desktop はインストールされていません。")
t("gdrive.not_running_short", "Google Drive for desktop is not running.", "Google Drive for desktop は起動していません。")
t("gdrive.quitting", "Asked Google Drive for desktop to quit. Its drive goes away once it has quit.", "Google Drive for desktop に終了を指示しました。終了するとドライブは表示されなくなります。")
t("gdrive.menu_install", "Install Google Drive for desktop with winget", "winget で Google Drive for desktop をインストール")
t("gdrive.menu_download_page", "Open Google Drive for desktop download page", "Google Drive for desktop のダウンロード ページを開く")
t("gdrive.menu_open", "Open Google Drive for desktop", "Google Drive for desktop を開く")
t("gdrive.menu_start", "Start Google Drive for desktop", "Google Drive for desktop を起動")
t("gdrive.menu_quit", "Quit Google Drive for desktop", "Google Drive for desktop を終了")
t("gdrive.menu_uninstall", "Uninstall Google Drive for desktop...", "Google Drive for desktop をアンインストール...")
t("gdrive.start_failed", "Could not start: {error}", "起動できませんでした: {error}")
t("job.moved", "Moved {count} items", "{count} 項目を移動しました")
t("job.trashed", "Moved {count} items to the Recycle Bin", "{count} 項目をごみ箱に移動しました")
t("job.deleted", "Deleted {count} items", "{count} 項目を削除しました")
t("job.cancel", "Cancel", "キャンセル")
t("job.cancelled", "Operation cancelled", "操作をキャンセルしました")
t("job.errors", "{count} errors occurred: {first}", "{count} 件のエラーが発生しました: {first}")
t("job.panicked", "stopped by an internal error", "内部のエラーで中断しました")
t("job.shutdown.copy", "Files are being copied.", "ファイルをコピーしています。")
t("job.shutdown.move", "Files are being moved.", "ファイルを移動しています。")
t("job.shutdown.trash", "Files are being moved to the Recycle Bin.", "ファイルをごみ箱に移動しています。")
t("job.shutdown.delete", "Files are being deleted.", "ファイルを削除しています。")
t("job.shutdown.several", "Files are being copied, moved or deleted.", "ファイルをコピー・移動・削除しています。")
t("tab.locked", "This tab is locked. Unlock it to close it.", "このタブはロックされています。閉じるには、ロックを解除してください。")
t("close_locked.title", "Locked tabs", "ロックしたタブ")
t("close_locked.message", "This window has {count} locked tab(s). Move them to another window before closing?", "このウィンドウには、ロックしたタブが {count} 個あります。ほかのウィンドウへ移してから閉じますか？")
t("close_locked.carry", "Move and Close", "移して閉じる")
t("close_locked.discard", "Close Without Moving", "移さずに閉じる")
t("close_jobs.title", "Close FileR", "FileR を閉じる")
t("close_jobs.asked", "{doing} Close FileR once it is done, or cancel it and close?", "{doing}終わってから FileR を閉じますか？ それとも、取り消して閉じますか？")
t("close_jobs.waiting", "{doing} FileR will close once it is done.", "{doing}終わったら FileR を閉じます。")
t("close_jobs.cancelling", "Cancelling. FileR will close once that is done.", "取り消しています。取り消しが終わったら FileR を閉じます。")
t("close_jobs.failed", "Done, but {count} errors occurred: {first} Close FileR?", "終わりましたが、{count} 件のエラーが発生しました: {first} FileR を閉じますか？")
t("close_jobs.wait", "Close When Done", "終わってから閉じる")
t("close_jobs.cancel", "Cancel and Close", "取り消して閉じる")
t("close_jobs.close", "Close", "閉じる")
t("close_jobs.keep", "Don't Close", "閉じない")
t("close_jobs.now", "Close Now", "今すぐ閉じる")
t("close_jobs.now_asked", 'Close FileR without waiting for it to finish? Copying and moving stop partway, and files and folders may be left partly written, under their own names or as "name.filer-tmp".', "終わるのを待たずに FileR を閉じますか？ コピー・移動は途中で止まり、途中のファイルやフォルダーが、本来の名前か「名前.filer-tmp」の名前で残ることがあります。")
t("close_jobs.now_asked_delete", "Close FileR without waiting for it to finish? Deleting and moving to the Recycle Bin stop partway.", "終わるのを待たずに FileR を閉じますか？ 削除・ごみ箱への移動は途中で止まります。")
t("close_jobs.back", "Keep Waiting", "待ち続ける")
t("close_jobs.called_off", "Closing FileR was called off.", "FileR を閉じるのを取りやめました。")
t("unfinished.title", "Copying Was Cut Short", "途中で終わったコピーがあります")
t("unfinished.title_unknown", "Copying May Have Been Cut Short", "途中で終わったコピーがあるかもしれません")
t("unfinished.message", 'When FileR last ended, copying or moving into the folders below had not finished. Files may be left partly written, under their own names or as "name.filer-tmp", and folders may be missing some of their contents. Check them, and delete what you do not need. Once you close this, it is not shown again.', "前回 FileR が終わったとき、次のフォルダーへのコピー・移動が途中でした。書きかけのファイルが本来の名前か「名前.filer-tmp」の名前で残っていたり、フォルダーの中身が足りなかったりすることがあります。確かめて、要らないものは削除してください。閉じると、次からは知らせません。")
t("unfinished.unknown_only", 'When FileR last ended, copying or moving may not have finished, but its record is damaged and where it was copying to is not known. Files may be left partly written, under their own names or as "name.filer-tmp". Once you close this, it is not shown again.', "前回 FileR が終わったとき、コピー・移動が途中だったかもしれません。記録が壊れていて、場所は分かりません。書きかけのファイルが本来の名前か「名前.filer-tmp」の名前で残っていることがあります。閉じると、次からは知らせません。")
t("unfinished.unknown", "Others may also have been cut short, but their record is damaged and where they were copying to is not known.", "このほかにも、記録が壊れていて場所の分からないコピー・移動があったかもしれません。")
t("unfinished.copying", "Copying: {names}", "コピー: {names}")
t("unfinished.moving", "Moving: {names}", "移動: {names}")
t("unfinished.from", "Moved from (part may be left here)", "移動元（一部が残っていることがあります）")
t("unfinished.more", "{names} and {count} more", "{names} ほか {count} 項目")
t("unfinished.gone", "Not found (deleted, or its drive is not connected)", "見つかりません（削除されたか、ドライブがつながっていません）")
t("unfinished.open", "Open", "開く")
t("unfinished.close", "Close", "閉じる")
t("confirm.title", "Delete", "削除の確認")
t("confirm.trash_one", 'Move "{name}" to the Recycle Bin?', "「{name}」をごみ箱に移動しますか?")
t("confirm.trash_many", "Move {count} items to the Recycle Bin?", "{count} 個の項目をごみ箱に移動しますか?")
t("confirm.delete_one", 'Permanently delete "{name}"?', "「{name}」を完全に削除しますか?")
t("confirm.delete_many", "Permanently delete {count} items?", "{count} 個の項目を完全に削除しますか?")
t("confirm.not_trashed_one", 'Could not move "{name}" to the Recycle Bin. Delete it permanently?', "「{name}」をごみ箱に移動できませんでした。完全に削除しますか?")
t("confirm.not_trashed_many", "Could not move {count} items to the Recycle Bin. Delete them permanently?", "{count} 個の項目をごみ箱に移動できませんでした。完全に削除しますか?")
t("confirm.not_trashed_code", "Error code: {code}", "エラー コード: {code}")
t("confirm.not_trashed_device", '"{name}" is a name Windows keeps for a device, so Windows can\'t take it for the item: it was not handed to the Recycle Bin', "「{name}」は Windows がデバイス用に予約している名前のため、Windows ではその項目として扱えません。ごみ箱には渡しませんでした")
t("confirm.not_trashed_trailing", '"{name}" ends in a period or a space, so Windows would take it for another item: it was not handed to the Recycle Bin', "「{name}」は名前の末尾がピリオドか空白のため、Windows では別の項目として扱われます。ごみ箱には渡しませんでした")
t("job.not_trashed", "could not move to the Recycle Bin (in use or not allowed, {code})", "ごみ箱に移動できませんでした (使用中またはアクセスが拒否されました、{code})")
t("confirm.irreversible", "This cannot be undone.", "この操作は元に戻せません。")
t("confirm.bookmark_one", 'Remove the bookmark "{name}"? (The folder or file itself is not deleted.)', "ブックマーク「{name}」を削除しますか?（フォルダーやファイル自体は削除されません）")
t("confirm.bookmark_folder", 'Delete the bookmark folder "{name}" and the {count} bookmarks in it? (Folders on disk are not deleted.)', "ブックマークのフォルダー「{name}」と、中のブックマーク {count} 件を削除しますか?（実際のフォルダーは削除されません）")
t("common.ok", "OK", "OK")
t("common.cancel", "Cancel", "キャンセル")
t("error.name_empty", "Please enter a name", "名前を入力してください")
t("error.name_invalid", "This name cannot be used", "この名前は使用できません")
t("error.name_chars", 'A file name can\'t contain any of: \\ / : * ? " < > |', 'ファイル名に次の文字は使えません: \\ / : * ? " < > |')
t("error.name_trailing", "A name can't end with a period or a space", "名前の末尾にピリオドや空白は使えません")
t("error.name_reserved", "This name is reserved by Windows for a device (CON, PRN, AUX, NUL, COM1, LPT1 and the like, with an extension or not), so it can't be used", "この名前は Windows がデバイス用に予約しているため使えません（CON・PRN・AUX・NUL・COM1・LPT1 など。拡張子を付けても同じです）")
t("error.into_itself", "A folder can't be copied or moved into itself", "フォルダーをそれ自身の中にコピー/移動することはできません")
t("error.menu_mixed_folders", "Items in different folders have no menu together: select those of one folder", "別々のフォルダーにある項目には、まとめてメニューを出せません。1 つのフォルダーの項目を選んでください")
t("error.symlink_skipped", "Skipped symbolic link", "シンボリックリンクはスキップしました")
t("error.path_not_found", "Path not found: {path}", "パスが見つかりません: {path}")
t("error.exists", '"{name}" already exists', "「{name}」は既に存在します")
t("error.rename", "Could not rename: {error}", "名前を変更できませんでした: {error}")
t("error.create_folder", "Could not create folder: {error}", "フォルダーを作成できませんでした: {error}")
t("error.open", "Could not open: {error}", "開けませんでした: {error}")
t("error.drop_refused", '"{name}" did not accept the dropped items', "「{name}」はドロップした項目を受け付けませんでした")
t("error.drop_on", 'Could not drop on "{name}": {error}', "「{name}」にドロップできませんでした: {error}")
t("error.shell_name", '"{name}" ends in a period or a space, so Windows would take it for another item: it was not handed to Windows. Rename it first', "「{name}」は名前の末尾がピリオドか空白のため、Windows では別の項目として扱われます。Windows には渡しませんでした。先に名前を変えてください")
t("error.missing_as_named", '"{path}" was not found. A name ending in a period or a space is looked for as it is, without dropping them as Windows does', "「{path}」は見つかりませんでした。末尾がピリオドか空白の名前は、Windows のように省かずに、そのままの名前で探します")
t("error.shell_device_name", '"{name}" is a name Windows keeps for a device, so Windows can\'t take it for the item: it was not handed to Windows. Rename it first', "「{name}」は Windows がデバイス用に予約している名前のため、Windows ではその項目として扱えません。Windows には渡しませんでした。先に名前を変えてください")
t("error.missing_device_named", '"{path}" was not found. A name Windows keeps for a device is looked for as an item of that name, not as the device', "「{path}」は見つかりませんでした。Windows がデバイス用に予約している名前は、デバイスではなく、その名前の項目として探します")
t("order.folders_first", "Folders first, then files", "フォルダーが先、ファイルが後")
t("order.files_first", "Files first, then folders", "ファイルが先、フォルダーが後")
t("order.mixed", "Files and folders mixed", "ファイルとフォルダーを混在")
t("scheme.dark", "Dark", "ダーク")
t("scheme.light", "Light", "ライト")
t("scheme.dark_soft", "Dark (Soft)", "ダークソフト")
t("scheme.light_soft", "Light (Soft)", "ライトソフト")

cats = {
    "quick": ("Quick", "クイック"),
    "folder": ("Folder", "フォルダー"),
    "view": ("View", "表示"),
    "sort": ("Sort", "並べ替え"),
    "inspector": ("Inspector", "インスペクター"),
    "panels": ("Panels", "パネル"),
    "tabs": ("Tabs", "タブ"),
    "goto": ("Go To", "移動"),
    "misc": ("Misc", "その他"),
    "options": ("Options", "オプション"),
    "scroll": ("Scroll", "スクロール"),
}
for k, (en, ja) in cats.items():
    t(f"cat.{k}", en, ja)

opts = {
    "language": ("Language", "言語", "Language of the user interface. Add languages by placing JSON files in the language files folder.", "画面の表示言語。言語ファイルのフォルダーに JSON を置くと言語を追加できます。"),
    "font_size": ("Font Size", "フォント サイズ", "Determines the scale of the whole UI.", "UI 全体の大きさを決めます。"),
    "inspector_font_size": ("Inspector Font Size", "インスペクターのフォント サイズ", "Font size used to display text contents in the inspector.", "インスペクターでテキストを表示するときの文字サイズ。"),
    "inspector_grows_window": ("Inspector Widens the Window", "インスペクターでウィンドウを広げる", "Opening the inspector widens the window by its size instead of narrowing the panel (lengthens it when the inspector is below), and closing it narrows the window by as much again. Maximized or full screen, the size the window goes back to changes instead. Not while it is snapped.", "インスペクターを開くとき、パネルを狭めずに、その分だけウィンドウを広げます（下に開くときは縦に伸ばします）。閉じると、その分だけ狭めます。最大化・全画面のときは、元に戻したときの大きさを変えます。スナップしているときは変えません。"),
    "animations": ("Animations", "アニメーション", "Applies animations to new popups, view scrolling and the text cursor.", "ポップアップの表示やスクロール、テキストカーソルにアニメーションを付けます。"),
    "show_tooltips": ("Show Tooltips", "ツールチップを表示", "Show tooltips when hovering over files, folders and interface elements.", "ファイルやフォルダー、画面の部品にポインターを重ねたときにツールチップを表示します。"),
    "overscroll": ("Scroll Past Last Item", "最後の項目より先までスクロール", "Lets the file list scroll past its last item, so the end of the list is not stuck at the bottom edge.", "ファイルの一覧で最後の項目より先までスクロールできるようにし、一覧の終わりが下端に張り付かないようにします。"),
    "thumbnails": ("Load Thumbnails", "サムネイルを読み込む", "Where to make thumbnails of images, videos and documents. Making one reads the file, which is slow on network drives.", "画像や動画、文書のサムネイルを作る場所です。サムネイルを作るにはファイルを読むため、ネットワーク ドライブでは時間がかかります。"),
    "cache_size": ("Thumbnail Cache Size", "サムネイルのキャッシュ サイズ", "Memory kept for thumbnails. Beyond it, those shown longest ago are let go.", "サムネイルのために使うメモリーの上限です。超えると、表示してから時間のたったものから手放します。"),
    "preview_memory": ("Preview Memory", "プレビューのメモリー", "Memory a picture drawn in the inspector (SVG, PDF, Illustrator) may take. One needing more is not shown: its embedded thumbnail is, if it has one.", "インスペクターで絵（SVG・PDF・Illustrator など）を描くときに使えるメモリーの上限です。これより多く要るものは表示せず、埋め込みのサムネイルがあればそれを表示します。"),
    "store_recents": ("Store Recents", "最近使った項目の保存", "How the folders you visit are kept for Recents.", "最近使った項目に、開いたフォルダーをどう残すかです。"),
    "reverse_scroll": ("Reverse Scroll Direction", "スクロール方向を反転", "Reverses the scroll direction in scrollable views.", "スクロールできる表示でスクロールの向きを逆にします。"),
    "smooth_scroll": ("Smooth Scrolling In Panels", "パネルを滑らかにスクロール", "Scrolls the file list smoothly with the mouse wheel. When off, the wheel moves the list by whole rows, as many as set in the Windows mouse settings, like Explorer.", "マウスのホイールでファイルの一覧を滑らかにスクロールします。オフにすると、エクスプローラーのように行単位で動かします（1 回に動く行数は Windows のマウスの設定に従います）。"),
    "sidebar_smooth_scroll": ("Smooth Scrolling In Sidebar", "サイドバーを滑らかにスクロール", "Scrolls the sidebar smoothly with the mouse wheel. When off, the wheel moves it by whole rows, as many as set in the Windows mouse settings, like the file list.", "マウスのホイールでサイドバーを滑らかにスクロールします。オフにすると、ファイルの一覧と同じく行単位で動かします（1 回に動く行数は Windows のマウスの設定に従います）。"),
    "spacing": ("Spacing", "行間", "Defines the space between items in a list.", "一覧の項目どうしの間隔。"),
    "round_corners": ("Round Corners", "角を丸くする", "Applies rounding to the corners of popups, buttons and selections.", "ポップアップ、ボタン、選択範囲の角を丸くします。"),
    "follow_system": ("System Light / Dark Scheme", "システムのライト/ダークに従う", "Automatically adapt between light and dark color schemes based on system settings.", "システム設定に合わせてライト/ダークを自動で切り替えます。"),
    "color_scheme": ("Color Scheme", "配色", "Applies a color palette to all UI elements.", "すべての UI 要素に適用する配色。"),
    "alternating_rows": ("Alternating Row Colors", "行の背景を交互に変える", "Applies alternating row colors to improve readability.", "読みやすさのため、行の背景色を交互に変えます。"),
    "inactive_dim": ("Inactive Panel Contents Opacity", "非アクティブなパネルの暗さ", "Dims inactive panel contents to make the active panel stand out.", "アクティブなパネルが目立つよう、他のパネルの内容を暗くします。"),
    "show_extensions": ("Show File Extension", "拡張子を表示", "Toggle the visibility of file extensions.", "ファイルの拡張子を表示します。"),
    "show_hidden": ("Show Hidden Files", "隠しファイルを表示", "Toggle the visibility of hidden files.", "隠しファイルを表示します。"),
    "show_system": ("Show System Files", "システム ファイルを表示", "Toggle the visibility of protected system files.", "保護されたシステム ファイルを表示します。"),
    "breadcrumbs": ("Display Path Breadcrumbs", "パンくずに履歴を表示", "Show previously visited subfolders in the address bar.", "以前に開いたサブフォルダーをアドレスバーに薄く表示します。"),
    "folder_sizes": ("Calculate Folder Sizes", "フォルダー サイズを計算", "Calculates folder sizes on local disks by scanning their contents.", "ローカル ディスク上のフォルダーの中身を走査してサイズを計算します。"),
    "selection_boxes": ("Show Selection Boxes", "選択ボックスを表示", "Toggle visibility of checkboxes when selecting multiple items.", "複数選択用のチェックボックスを表示します。"),
    "single_click": ("Single-click To Open In Panels", "パネルの項目をシングルクリックで開く", "Open items in the file lists of the panels with a single click. When off, they open with a double click.", "パネルのファイルの一覧で、項目をシングルクリックで開きます。オフのときはダブルクリックで開きます。"),
    "sidebar_single_click": ("Single-click To Open In Sidebar", "サイドバーの項目をシングルクリックで開く", "Open places, drives and bookmarks in the sidebar, and open or close its sections and bookmark folders, with a single click. When off, use a double click (Recents still opens with a click).", "サイドバーの場所・ドライブ・ブックマークを開くことと、見出しやブックマークのフォルダーを開閉することを、シングルクリックで行います。オフのときはダブルクリックで行います（最近使った項目はクリックで開きます）。"),
    "double_click_parent": ("Double-click To Parent", "ダブルクリックで上へ", "Go to the parent folder by double clicking the background.", "何もない所をダブルクリックすると上のフォルダーへ移動します。"),
    "click_select": ("Click To Select", "クリックで選べる範囲", "Where a click in a row of the details view chooses its item. With the name column only, the other columns are like the background (a double click goes to the parent folder); a rubber band chooses from anywhere.", "詳細表示で、行のどこをクリックするとその項目を選ぶかです。名前列だけにすると、ほかの列は何もない所と同じ扱いになります (ダブルクリックで上へ)。矩形選択は、どの列からでも選べます。"),
    "char_key": ("Character Key Action", "文字キーの動作", "Determines the action when you press character keys without modifiers.", "修飾キーなしで文字キーを押したときの動作。"),
    "new_tab": ("New Tab Show", "新しいタブの場所", "Location to open in a new tab.", "新しいタブで開く場所。"),
    "new_window": ("New Window Show", "新しいウィンドウの場所", "Location to open in a new window (Ctrl+N, the taskbar, starting FileR again).", "新しいウィンドウ (Ctrl+N、タスクバー、FileR をもう一度起動) で開く場所。"),
    "explorer_menu": ("Open In FileR From Explorer", "エクスプローラーに「FileR で開く」を追加", "Add Open in FileR to the right-click menu of folders, drives and the desktop in Explorer (on Windows 11, under Show more options).", "エクスプローラーとデスクトップで、フォルダー・ドライブ・何もない所の右クリック メニューに「FileR で開く」を追加します (Windows 11 では「その他のオプションを確認」の中)。"),
    "startup": ("Load On Startup", "起動時に開く場所", "Previous session or a location to load on startup.", "起動時に前回のセッションを復元するか、指定の場所を開きます。"),
    "confirm_delete": ("Confirm Before Recycling", "ごみ箱へ移動する前に確認", "Ask before moving items to the Recycle Bin.", "項目をごみ箱へ移動する前に確認します。"),
    "check_updates": ("Check For Updates At Startup", "起動時に更新を確認", "Look for a newer release on GitHub when FileR starts.", "FileR の起動時に、GitHub で新しいリリースがあるか確認します。"),
    "key_bindings": ("Key Bindings", "キーの割り当て", "Change the keys of the commands (also from the keyboard button of a command in the command palette).", "コマンドのキーを変更します (コマンドパレットで、コマンドのキーボードのボタンからも変更できます)。"),
    "ignored_extensions": ("Ignored Shell Extensions", "無視するシェル拡張", "Shell extensions (DLL names) never loaded into FileR, for ones that hang or crash. Takes effect after a restart.", "FileR に読み込ませないシェル拡張 (DLL 名)。止まる・落ちる拡張を外すときに使います。再起動後に反映されます。"),
    "locale_folder": ("Language Files Folder", "言語ファイルのフォルダー", "Open the folder where additional <language-code>.json files can be placed.", "追加の言語ファイル (<言語コード>.json) を置くフォルダーを開きます。"),
    "theme_folder": ("Color Scheme Files Folder", "配色ファイルのフォルダー", "Open the folder for additional <id>.json color schemes (sepia.json is an example).", "追加の配色ファイル (<ID>.json) のフォルダーを開きます。sepia.json が見本です。"),
}
for k, (en, ja, den, dja) in opts.items():
    t(f"opt.{k}", en, ja)
    t(f"opt.{k}.desc", den, dja)
t("opt.language_auto", "Automatic (system)", "自動 (システムの言語)")
t("opt.thumbnails.always", "Always", "常に")
t("opt.thumbnails.local", "Local Disks Only", "ローカル ディスクのみ")
t("opt.thumbnails.never", "Never", "読み込まない")
t("opt.store_recents.persistent", "Persistent", "保存する")
t("opt.store_recents.session", "This Session Only", "起動中のみ")
t("opt.store_recents.off", "Don't Keep", "記録しない")
t("opt.click_select.name", "Name Column Only", "名前列だけ")
t("opt.click_select.row", "Whole Row", "行全体")
t("opt.char_key.filter", "Type In Filter", "フィルターに入力")
t("opt.char_key.jump", "Jump To Name", "名前へジャンプ")
t("opt.char_key.ignore", "Do Nothing", "何もしない")
t("opt.location.current", "Current", "現在のフォルダー")
t("opt.location.home", "Home", "ホーム")
t("opt.location.last_session", "Last Session", "前回のセッション")
t("opt.open", "Open", "開く")
t("opt.reset", "Reset to default", "既定値に戻す")
t("ignored.placeholder", "Type a DLL name to add (e.g. Example64.dll)...", "追加する DLL 名を入力 (例: Example64.dll)...")
t("ignored.add", "Add \"{name}\"", "「{name}」を追加")
t("ignored.listed", "Ignored", "無視している拡張")
t("ignored.third_party", "Third-party shell extensions", "サードパーティのシェル拡張")
t("ignored.windows", "Windows shell extensions (context menu)", "Windows 標準のシェル拡張 (右クリックメニュー)")
t("ignored.scanning", "Looking up the registered shell extensions...", "登録されているシェル拡張を調べています...")
t("ignored.items", "Removes: {items}", "消える項目: {items}")
t("ignored.no_items", "No context menu items for this file", "このファイルでは右クリックの項目なし")
t("ignored.probing", "Finding its context menu items...", "右クリックの項目を調べています...")
t("ignored.more_classes", "{name} and {count} more", "{name} ほか {count} 件")
t("ignored.not_registered", "Not registered as a shell extension", "シェル拡張として登録されていません")
t("ignored.sample", "Items are those shown when right-clicking \"{name}\".", "項目は「{name}」を右クリックしたときのものです。")
t("role.context_menu", "Context menu", "右クリックメニュー")
t("drag.copy_to", "+ Copy to {name}", "＋ {name} へコピー")
t("drag.move_to", "→ Move to {name}", "→ {name} へ移動")
t("drag.link_to", "↗ Create link in {name}", "↗ {name} にリンクを作成")
t("drag.open_with", "→ Open with {name}", "→ {name} で開く")
t("drag.copy", "Copy", "コピー")
t("drag.move", "Move", "移動")
t("drag.link", "Create link", "リンクの作成")
t("drag.link_name", "{name} - Shortcut", "{name} - ショートカット")
t("drag.failed", "Could not drag: {error}", "ドラッグできませんでした: {error}")
t("drag.not_held", "Deleted by 7-Zip before it could be kept, so it was not dropped", "7-Zip が消す前に確保できなかったため、入れられませんでした")
t("ignore_item.button", "Ignore the extension that adds this item", "この項目を出している拡張を無視")
t("ignore_item.finding", "Finding the extension that adds \"{label}\"...", "「{label}」を出している拡張を調べています...")
t("ignore_item.found", "\"{label}\" is added by {dll}.", "「{label}」は {dll} が出しています。")
t("ignore_item.not_found", "No shell extension adds \"{label}\" (a Windows item, or a new-style extension that cannot be ignored here).", "「{label}」を出しているシェル拡張は見つかりませんでした (Windows 標準の項目か、ここでは無視できない新しい形式の拡張です)。")
t("ignore_item.ignore", "Ignore {dll}", "{dll} を無視する")
t("ignore_item.ignore_desc", "Everything it does is removed from FileR, not only this item. Takes effect after a restart.", "この項目だけでなく、この拡張の機能がすべて FileR から外れます。再起動後に反映されます。")
t("ignore_item.cancel", "Cancel", "キャンセル")
t("ignore_item.close", "Close", "閉じる")
t("role.drag_drop", "Drag and drop", "ドラッグ＆ドロップ")
t("role.property_sheet", "Properties page", "プロパティのページ")
t("role.overlay", "Icon overlay", "アイコンのオーバーレイ")
t("role.thumbnail", "Thumbnails", "サムネイル")
t("role.preview", "Preview", "プレビュー")
t("role.icon", "Icons", "アイコン")
t("keys.default", "Default", "既定")
t("keys.count", "{count} changed", "{count} 件を変更")
t("keys.list_title", "Choose a command to change its keys. The reset button returns it to the default keys.", "キーを変えるコマンドを選びます。元に戻すボタンで既定のキーに戻ります。")
t("keys.list_placeholder", "Search commands or keys...", "コマンドやキーを検索...")
t("keys.title", "Keys of \"{name}\"", "「{name}」のキー")
t("keys.assigned", "Keys", "割り当てたキー")
t("keys.none", "None", "なし")
t("keys.remove_hint", "Select to remove this key.", "選ぶとこのキーを外します。")
t("keys.taken", "The listing uses this key itself in some views (moving the cursor), so the command may not run there.", "一覧ではカーソル移動などに使うキーのため、場面によってはコマンドが働きません。")
t("keys.fixed", "Mouse actions cannot be changed.", "マウスの操作は変更できません。")
t("keys.add", "Add a Key...", "キーを追加...")
t("keys.add.desc", "Select this, then press the key to add.", "選んでから、追加するキーを押します。")
t("keys.press", "Press the key to add (Escape to cancel)", "追加するキーを押してください (Esc でやめる)")
t("keys.press.desc", "Ctrl, Shift and Alt can be held with it.", "Ctrl・Shift・Alt と組み合わせられます。")
t("keys.reset", "Reset to Default Keys", "既定のキーに戻す")
t("keys.reset.desc", "Default: {keys}", "既定: {keys}")
t("keys.conflict", "{key} already runs \"{names}\".", "{key} は「{names}」に割り当て済みです。")
t("keys.replace", "Remove It There and Add It Here", "そちらから外して、こちらに割り当てる")
t("keys.cancel", "Cancel", "やめる")
t("keys.needs_modifier", "Keys that type a character need Ctrl or Alt.", "文字を入力するキーは、Ctrl か Alt と組み合わせてください。")
t("ignored.remove_hint", "Select to stop ignoring it.", "選ぶと一覧から外します。")
t("ignored.automatic", "{name} (automatic)", "{name} (自動)")
t("ignored.automatic_hint", "Ignored automatically: Work Folders is not set up, and this extension leaves a thread behind on every right-click. Select to load it.", "ワークフォルダーが設定されていないため、自動で無視しています (右クリックのたびにスレッドが残る拡張です)。選ぶと読み込みます。")
t("ignored.loaded", "{name} (set to load)", "{name} (読み込む設定)")
t("ignored.loaded_hint", "Ignored automatically where Work Folders is not set up, but set to load here. Select to ignore it automatically again.", "ワークフォルダーが設定されていないため自動で無視する拡張ですが、読み込む設定にしています。選ぶと自動で無視する設定に戻します。")
t("ignored.automatic_note", "The count includes {name}, ignored automatically (Work Folders is not set up).", "件数には、自動で無視している {name} を含みます (ワークフォルダーが設定されていないため)。")
t("ignored.count", "{count}", "{count} 件")
t("ignored.none", "None", "なし")
t("ignored.status", "{count} COM classes kept out now. Changes apply after a restart.", "現在 {count} 個の COM クラスを読み込ませていません。変更は再起動後に反映されます。")
t("update.title", "Update Available", "更新があります")
t("update.offer", "FileR {version} is available (you have {current}). Update and restart FileR now?", "FileR {version} が公開されています（現在は {current}）。今すぐ更新して再起動しますか？")
t("update.notes", "View release notes", "リリースノートを見る")
t("update.now", "Update and Restart", "更新して再起動")
t("update.later", "Later", "後で")
t("update.checking", "Checking for updates...", "更新を確認しています...")
t("update.busy", "An update check or download is already running.", "更新の確認またはダウンロードを実行中です。")
t("update.latest", "FileR {version} is the latest version.", "FileR {version} は最新版です。")
t("update.no_release", "No release has been published yet.", "公開されたリリースはまだありません。")
t("update.downloading", "Downloading FileR {version}...", "FileR {version} をダウンロードしています...")
t("update.after_jobs", "The update is ready. FileR restarts when the running operations finish.", "更新の準備ができました。実行中の操作が終わると FileR を再起動します。")
t("update.after_shell", "The update is ready. FileR restarts when the work started from the context menu (such as compressing to a ZIP file) finishes.", "更新の準備ができました。右クリックメニューから始めた作業 (ZIP への圧縮など) が終わると FileR を再起動します。")
t("update.no_access", "Could not read the releases. While the repository is private, sign in with the GitHub CLI (gh auth login).", "リリースを読み取れませんでした。リポジトリが非公開の間は、GitHub CLI でサインインしてください (gh auth login)。")
t("update.no_asset", "The release has no FileR.exe or checksum file.", "リリースに FileR.exe またはチェックサムのファイルがありません。")
t("update.mismatch", "The download did not match its checksum and was discarded.", "ダウンロードしたファイルがチェックサムと一致しないため、破棄しました。")
t("update.read_only", "FileR's folder cannot be written. Download the new version from the release page.", "FileR のフォルダーに書き込めません。リリースのページから新しい版をダウンロードしてください。")
t("update.failed", "Update failed: {error}", "更新に失敗しました: {error}")
t("update.restart_failed", "The update is installed, but FileR could not restart: {error}", "更新は完了しましたが、FileR を再起動できませんでした: {error}")
t("ignored.restart", "Restart FileR to apply the ignored shell extensions.", "無視するシェル拡張は、FileR の再起動後に反映されます。")
t("key.mouse_middle", "MouseMiddle", "中ボタン")
t("key.double_click", "DoubleClick", "ダブルクリック")
t("toast.menu_waiting", "Waiting for a shell extension to build the menu...", "シェル拡張がメニューを返すのを待っています…")
t("toast.cache_lowered", "The thumbnail cache size was lowered from {from} MiB to {to} MiB to use less memory. You can change it in Options under Thumbnail Cache Size.", "サムネイルのキャッシュの上限を {from} MiB から {to} MiB に下げました（メモリーの使用を抑えるため）。オプションの「サムネイルのキャッシュ サイズ」で変えられます。")

C = {
    "toggle_subfolders": ("Toggle Subfolders", "サブフォルダーを含める", "Include files and folders from subfolders in the current listing.", "サブフォルダー内のファイルとフォルダーも一覧に含めます。"),
    "toggle_inspector": ("Toggle Inspector", "インスペクターの切り替え", "Show the inspector to the right in the currently active panel, or close it when it is there.", "アクティブなパネルの右にインスペクターを表示します。右に表示中なら閉じます。"),
    "split_right": ("Split Right", "右に分割", "Split current panel to the right.", "現在のパネルを右に分割します。"),
    "split_bottom": ("Split Bottom", "下に分割", "Split current panel to the bottom.", "現在のパネルを下に分割します。"),
    "new_tab": ("Open New Tab", "新しいタブを開く", "Open a new tab based on the New Tab Show setting.", "「新しいタブの場所」の設定に従って新しいタブを開きます。"),
    "close_tab": ("Close Tab", "タブを閉じる", "Close the current tab. If it is the only tab in the panel, this will close the panel.", "現在のタブを閉じます。パネル内の唯一のタブならパネルを閉じます。"),
    "options": ("Options", "オプション", "Open the options to adjust settings of this program.", "このプログラムの設定を変更します。"),
    "open_file_explorer": ("Open File Explorer", "エクスプローラーで開く", "Open the OS file explorer on the current path.", "現在の場所を Windows のエクスプローラーで開きます。"),
    "open_console": ("Open Console", "コンソールを開く", "Open a console on the current path.", "現在の場所でコンソールを開きます。"),
    "toggle_extensions": ("Toggle File Extension", "拡張子の表示切り替え", "Toggle the visibility of file extensions.", "ファイルの拡張子の表示を切り替えます。"),
    "toggle_hidden": ("Toggle Hidden Files", "隠しファイルの表示切り替え", "Toggle the visibility of hidden files.", "隠しファイルの表示を切り替えます。"),
    "toggle_system": ("Toggle System Files", "システム ファイルの表示切り替え", "Toggle the visibility of system files.", "システム ファイルの表示を切り替えます。"),
    "activate": ("Activate", "開く", "Open selected files or folders. Multiple folders open in separate tabs.", "選択したファイルやフォルダーを開きます。複数のフォルダーは別々のタブで開きます。"),
    "toggle_cursor_selection": ("Toggle File Cursor Selection", "カーソル位置の選択を切り替え", "Toggle selection of the item at the cursor without affecting other selections.", "他の選択はそのままに、カーソル位置の項目の選択を切り替えます。"),
    "open_in_new_tab": ("Open In New Tab", "新しいタブで開く", "Open selected folders in new tabs. For files, opens containing folders.", "選択したフォルダーを新しいタブで開きます。ファイルの場合は親フォルダーを開きます。"),
    "open_in_right_split": ("Open In Right Split", "右に分割して開く", "Open selected folders in new panels to the right.", "選択したフォルダーを右側の新しいパネルで開きます。"),
    "open_in_bottom_split": ("Open In Bottom Split", "下に分割して開く", "Open selected folders in new panels to the bottom.", "選択したフォルダーを下側の新しいパネルで開きます。"),
    "open_in_new_window": ("Open In New Window", "新しいウィンドウで開く", "Open selected folders in new windows.", "選択したフォルダーを新しいウィンドウで開きます。"),
    "tree_open": ("Open In Tree", "ツリーで展開", "Expand selected folders in the tree.", "選択したフォルダーをツリーで展開します。"),
    "tree_close": ("Close In Tree", "ツリーで折りたたむ", "Collapse selected folders in the tree.", "選択したフォルダーをツリーで折りたたみます。"),
    "tree_open_all": ("Open All In Tree", "ツリーですべて展開", "Expand selected folders and their subfolders in the tree.", "選択したフォルダーとそのサブフォルダーをツリーで展開します。"),
    "folder_dropdown": ("Open Folder Dropdown", "フォルダーのドロップダウン", "Open the dropdown of subfolders.", "サブフォルダーのドロップダウンを開きます。"),
    "types_dropdown": ("Open Types Dropdown", "種類のドロップダウン", "Open the dropdown to toggle visibility for specific file types.", "ファイルの種類ごとの表示を切り替えるドロップダウンを開きます。"),
    "back": ("Back", "戻る", "Go to the previous folder in the history.", "履歴の前のフォルダーに戻ります。"),
    "forward": ("Forward", "進む", "Go to the next folder in the history.", "履歴の次のフォルダーに進みます。"),
    "up": ("Up To Folder", "上のフォルダーへ", "Open the parent of the current folder.", "現在のフォルダーの親を開きます。"),
    "address_bar": ("Open Address Bar", "アドレスバーを編集", "Edit the current path.", "現在のパスを編集します。"),
    "focus_filter": ("Filter", "絞り込み", "Type in the filter of the listing.", "一覧の絞り込みに入力します。"),
    "properties": ("Inspect", "プロパティ", "Open the system properties window for the selected items.", "選択した項目のプロパティを表示します。"),
    "context_menu": ("Open Context Menu", "コンテキスト メニューを開く", "Open the system context menu for the selected items.", "選択した項目のシステム コンテキスト メニューを開きます。"),
    "copy": ("Copy", "コピー", "Copy selected items to the clipboard.", "選択した項目をクリップボードにコピーします。"),
    "cut": ("Cut", "切り取り", "Cut selected items to the clipboard.", "選択した項目を切り取ります。"),
    "paste": ("Paste", "貼り付け", "Paste files from the system clipboard into the current folder.", "クリップボードのファイルを現在のフォルダーに貼り付けます。"),
    "delete": ("Delete", "削除", "Move selected items to the Recycle Bin.", "選択した項目をごみ箱に移動します。"),
    "delete_permanently": ("Delete Permanently", "完全に削除", "Delete selected items without using the Recycle Bin.", "ごみ箱を使わずに選択した項目を削除します。"),
    "rename": ("Rename", "名前の変更", "Rename the item under the cursor.", "カーソル位置の項目の名前を変更します。"),
    "new_folder": ("New Folder", "新しいフォルダー", "Create a new folder in the current folder.", "現在のフォルダーに新しいフォルダーを作成します。"),
    "select_all": ("Select All", "すべて選択", "Select every item in the listing.", "一覧のすべての項目を選択します。"),
    "copy_path": ("Copy Path", "パスのコピー", "Copy the paths of selected items as text.", "選択した項目のパスを文字列としてコピーします。"),
    "toggle_bookmark": ("Toggle Bookmark", "ブックマークの切り替え", "Add or remove the current folder from bookmarks.", "現在のフォルダーをブックマークに追加/削除します。"),
    "bookmark_selection": ("Bookmark Selected Items", "選択項目をブックマーク", "Add the selected folders and files to bookmarks.", "選択したフォルダーやファイルをブックマークに追加します。"),
    "refresh": ("Refresh", "最新の情報に更新", "Reload all listings.", "すべての一覧を読み込み直します。"),
    "view_details": ("View Details", "詳細表示", "Display files with detailed information and metadata.", "ファイルを詳細情報付きで表示します。"),
    "view_tree": ("View Tree", "ツリー表示", "Display files in a hierarchical view with expandable folders.", "フォルダーを展開できる階層表示にします。"),
    "view_list": ("View List", "一覧表示", "Display files in compact columns for quick scanning.", "ファイルを詰めた段組みで表示します。"),
    "view_medium_icons": ("View Medium Icons", "中アイコン表示", "Display files as medium sized icons.", "中くらいのアイコンで表示します。"),
    "view_large_icons": ("View Large Icons", "大アイコン表示", "Show files as large icons for easier recognition.", "大きいアイコンで表示します。"),
    "view_xl_icons": ("View XL Icons", "特大アイコン表示", "Show files with extra large icons.", "特大のアイコンで表示します。"),
    "zoom_in": ("Zoom In Content", "拡大", "Increase size of file icons in the current listing.", "一覧のアイコンを大きくします。"),
    "zoom_out": ("Zoom Out Content", "縮小", "Decrease size of file icons in the current listing.", "一覧のアイコンを小さくします。"),
    "sort_name": ("Sort By Name", "名前で並べ替え", "Sort contents by name, treating digits as numbers.", "名前で並べ替えます (数字は数値として比較)。"),
    "sort_type": ("Sort By Type", "種類で並べ替え", "Sort contents by file type.", "ファイルの種類で並べ替えます。"),
    "sort_modified": ("Sort By Date Modified", "更新日時で並べ替え", "Sort contents by last modified date.", "更新日時で並べ替えます。"),
    "sort_size": ("Sort By Size", "サイズで並べ替え", "Sort contents by size.", "サイズで並べ替えます。"),
    "toggle_folders": ("Toggle Folders", "フォルダーの表示切替", "Show or hide folders in the current listing.", "現在の一覧でフォルダーを表示／非表示にします。"),
    "toggle_files": ("Toggle Files", "ファイルの表示切替", "Show or hide files in the current listing.", "現在の一覧でファイルを表示／非表示にします。"),
    "cycle_folders_order": ("Cycle Folders Sort Order", "フォルダーの並び順を切り替え", "Cycle how folders and files are sorted: folders first, files first or mixed together.", "フォルダーとファイルの並べ方を、フォルダーが先・ファイルが先・混在の順に切り替えます。"),
    "sort_reverse": ("Reverse Sort Order", "並び順を反転", "Switch between ascending and descending order.", "昇順と降順を切り替えます。"),
    "toggle_inspector_layout": ("Toggle Inspector Below", "インスペクターを下に表示", "Show the inspector below the listing in the currently active panel, or close it when it is there.", "アクティブなパネルの下にインスペクターを表示します。下に表示中なら閉じます。"),
    "next_panel": ("Select Next Panel", "次のパネル", "Select the next panel.", "次のパネルを選択します。"),
    "prev_panel": ("Select Previous Panel", "前のパネル", "Select the previous panel.", "前のパネルを選択します。"),
    "panel_left": ("Select Left Panel", "左のパネル", "Select the panel to the left.", "左のパネルを選択します。"),
    "panel_right": ("Select Right Panel", "右のパネル", "Select the panel to the right.", "右のパネルを選択します。"),
    "panel_above": ("Select Panel Above", "上のパネル", "Select the panel above.", "上のパネルを選択します。"),
    "panel_below": ("Select Panel Below", "下のパネル", "Select the panel below.", "下のパネルを選択します。"),
    "close_panel": ("Close Panel", "パネルを閉じる", "Close the current panel.", "現在のパネルを閉じます。"),
    "next_tab": ("Select Next Tab", "次のタブ", "Select the next tab.", "次のタブを選択します。"),
    "prev_tab": ("Select Previous Tab", "前のタブ", "Select the previous tab.", "前のタブを選択します。"),
    "shift_tab_left": ("Shift Tab Left", "タブを左へ移動", "Move the current tab to the left.", "現在のタブを左へ移動します。"),
    "shift_tab_right": ("Shift Tab Right", "タブを右へ移動", "Move the current tab to the right.", "現在のタブを右へ移動します。"),
    "tab_menu": ("Tab Menu", "タブ メニュー", "Open the menu for the selected tab.", "選択中のタブのメニューを開きます。"),
    "duplicate_tab": ("Duplicate Tab", "タブを複製", "Duplicate the current tab in the same folder.", "現在のタブを同じフォルダーで複製します。"),
    "duplicate_tab_new_window": ("Duplicate Tab To New Window", "タブを新しいウィンドウに複製", "Open the current folder in a new window.", "現在のフォルダーを新しいウィンドウで開きます。"),
    "toggle_tab_lock": ("Lock Tab", "タブをロック", "Lock or unlock the current tab (or double-click the tab). A locked tab does not close, and opens other folders in a new tab.", "現在のタブをロック、またはロック解除します（タブのダブルクリックでも切り替えられます）。ロックしたタブは閉じず、ほかのフォルダーは新しいタブで開きます。"),
    "close_other_tabs": ("Close Other Tabs", "他のタブを閉じる", "Close every other tab in the panel.", "パネル内の他のタブをすべて閉じます。"),
    "close_left_tabs": ("Close Left Tabs", "左のタブを閉じる", "Close tabs to the left of the current one.", "現在のタブより左のタブを閉じます。"),
    "close_right_tabs": ("Close Right Tabs", "右のタブを閉じる", "Close tabs to the right of the current one.", "現在のタブより右のタブを閉じます。"),
    "close_all_tabs": ("Close All Tabs", "すべてのタブを閉じる", "Close every tab in the panel.", "パネル内のすべてのタブを閉じます。"),
    "reopen_closed_tab": ("Reopen Closed Tab", "閉じたタブを開き直す", "Open the tab closed last again, in its place.", "最後に閉じたタブを、元の場所に開き直します。"),
    "goto": ("GoTo", "移動", "Open or expand a folder by name or path.", "名前やパスでフォルダーを開きます。"),
    "commands": ("Commands", "コマンド", "Search and run commands.", "コマンドを検索して実行します。"),
    "new_window": ("New Window", "新しいウィンドウ", "Open a new window at the New Window Show location.", "「新しいウィンドウの場所」の設定に従って新しいウィンドウを開きます。"),
    "quit": ("Quit", "終了", "Close every window and quit FileR, as Close All Windows on the taskbar. All windows open again at the next start.", "タスクバーの「すべてのウィンドウを閉じる」と同じく、すべてのウィンドウを閉じて FileR を終了します。次に起動すると、すべてのウィンドウが復元されます。"),
    "close_window": ("Close Window", "ウィンドウを閉じる", "Close the currently opened window.", "現在のウィンドウを閉じます。"),
    "reset_view": ("Reset View To Default", "表示を既定に戻す", "Show this folder with the default view settings (sort, folders first, view, columns).", "このフォルダーの表示（並べ替え、フォルダーを先に、表示の形式、列）を既定に戻します。"),
    "reset_default_view": ("Reset Default View", "既定の表示を工場出荷時に戻す", "Show folders without a view of their own as out of the box again (undoes Set View As Default).", "表示を変えていないフォルダーの既定の表示を、工場出荷時に戻します (「現在の表示を既定に設定」を取り消します)。"),
    "set_default_view": ("Set View As Default", "現在の表示を既定に設定", "Make how this folder is shown the default for folders shown no other way.", "このフォルダーの今の表示を、ほかに表示を変えていないフォルダーの既定にします。"),
    "clear_folder_views": ("Clear Folder Views", "フォルダー表示をすべて消去", "Remove saved view settings for all folders.", "すべてのフォルダーの保存された表示設定を削除します。"),
    "size_all_columns_to_fit": ("Size All Columns To Fit", "すべての列の幅を合わせる", "Fit every detail column to its content.", "詳細表示のすべての列の幅を、中身に合わせます。"),
    "minimize_window": ("Minimize Window", "ウィンドウを最小化", "Minimize the currently opened window.", "現在のウィンドウを最小化します。"),
    "toggle_fullscreen": ("Toggle Fullscreen", "全画面表示の切り替え", "Toggle fullscreen mode.", "全画面表示を切り替えます。"),
    "toggle_quick_access": ("Toggle Quick Access", "クイック アクセスの切り替え", "Toggle the Quick Access sidebar.", "クイック アクセスのサイドバーを開閉します。"),
    "open_config_folder": ("Open Config Folder", "設定フォルダーを開く", "Open the folder with options and language files.", "設定と言語ファイルのフォルダーを開きます。"),
    "check_updates": ("Check For Updates", "更新を確認", "Look for a newer release on GitHub and install it.", "GitHub で新しいリリースを確認し、あれば更新します。"),
    "google_drive": ("Google Drive", "Google Drive", "Open Google Drive for desktop, or install it when it is not installed.", "Google Drive for desktop を開きます。インストールされていなければ、インストールを案内します。"),
    "quit_google_drive": ("Quit Google Drive For Desktop", "Google Drive for desktop を終了", "Ask Google Drive for desktop to quit (when it runs).", "起動している Google Drive for desktop に終了を指示します。"),
    "uninstall_google_drive": ("Uninstall Google Drive For Desktop", "Google Drive for desktop をアンインストール", "Uninstall Google Drive for desktop with winget (asks first).", "winget で Google Drive for desktop をアンインストールします（実行前に確認します）。"),
    "reset_font_size": ("Reset Font Size", "フォント サイズをリセット", "Reset the main font size and restore the original UI scale.", "フォント サイズを既定に戻します。"),
    "font_size_up": ("Increase Font Size", "フォントを大きく", "Increase the main font size.", "フォント サイズを大きくします。"),
    "font_size_down": ("Decrease Font Size", "フォントを小さく", "Decrease the main font size.", "フォント サイズを小さくします。"),
    "scroll_select_up": ("Scroll Select Up", "1 ページ上を選択", "Scroll up by a page and select an item.", "1 ページ上にスクロールして項目を選択します。"),
    "scroll_select_down": ("Scroll Select Down", "1 ページ下を選択", "Scroll down by a page and select an item.", "1 ページ下にスクロールして項目を選択します。"),
    "select_first": ("Select First", "先頭を選択", "Select the first item.", "先頭の項目を選択します。"),
    "select_last": ("Select Last", "末尾を選択", "Select the last item.", "末尾の項目を選択します。"),
}
for n in range(1, 9):
    C[f"select_tab_{n}"] = (f"Select Tab {n}", f"{n} 番目のタブ", f"Select the tab #{n} if it exists.", f"{n} 番目のタブがあれば選択します。")
for k, (en, ja, den, dja) in C.items():
    t(f"cmd.{k}", en, ja)
    t(f"cmd.{k}.desc", den, dja)

for lang, idx in (("en", 0), ("ja", 1)):
    data = {k: v[idx] for k, v in T.items()}
    with open(f"locales/{lang}.json", "w", encoding="utf-8", newline="\n") as f:
        json.dump(data, f, ensure_ascii=False, indent=2)
        f.write("\n")
print(len(T), "keys")
