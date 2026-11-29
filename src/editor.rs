use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
};
use std::path::{Path, PathBuf};

use crate::buffer::{Buffer, find_matches_in_line};
use crate::completion::{complete_path, expand_tilde};
use crate::plugin::PluginEngine;
use crate::syntax::{SyntaxRegistry, highlight_line};

/// エディタのプレフィックスキー入力状態。
#[derive(Debug, PartialEq, Eq)]
pub enum PrefixKey {
    /// プレフィックスなしの通常状態
    None,
    /// `Ctrl+x` が押された後の状態
    CtrlX,
    /// `Ctrl+x r` が押された後の状態（矩形編集プレフィックス）
    CtrlXR,
    /// `Esc` (Meta) が押された後の状態
    Meta,
}

/// ミニバッファプロンプトの種類。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptType {
    /// ファイル名指定での保存プロンプト（`Save file as: ` / `Write file: `）
    SaveAs,
    /// 既存ファイル上書き確認ダイアログ
    ConfirmOverwrite(String),
    /// ファイルオープンプロンプト（`Find file: `）
    FindFile,
    /// 未保存変更がある場合の終了確認プロンプト
    ConfirmQuit,
    /// Rhai スクリプト式の評価プロンプト（`Eval Rhai (M-x): `）
    EvalRhai,
    /// インクリメンタル検索プロンプト（`I-search: ` / `I-search backward: `）
    Search,
    /// 矩形領域文字列置換プロンプト（`String rectangle: `）
    StringRectangle {
        start: (usize, usize),
        end: (usize, usize),
    },
}

/// インクリメンタル検索の方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchDirection {
    /// 前方検索（`C-s` / `isearch-forward`）
    Forward,
    /// 後方検索（`C-r` / `isearch-backward`）
    Backward,
}

/// インクリメンタル検索の実行状態を保持する構造体。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchState {
    /// 検索開始時のカーソル位置 `(row, col)`（`C-g` キャンセル時の復元用）
    pub origin_cursor: (usize, usize),
    /// 検索開始時のスクロール位置 `(scroll_row, scroll_col)`（`C-g` キャンセル時の復元用）
    pub origin_scroll: (usize, usize),
    /// 現在の検索方向
    pub direction: SearchDirection,
    /// 現在マッチしている位置 `(row, col)`（未マッチ時は `None`）
    pub current_match: Option<(usize, usize)>,
    /// バッファ端を越えてラップアラウンド検索が行われたかどうか
    pub wrapped: bool,
}

/// ミニバッファでのプロンプト入力状態と補完ステート。
#[derive(Debug, Clone)]
pub struct PromptState {
    /// プロンプトの種別
    pub prompt_type: PromptType,
    /// 画面左側に表示されるプロンプトラベル（例: `"Find file: "`）
    pub label: String,
    /// ユーザーが入力中の文字列
    pub input: String,
    /// 入力文字列内のカーソル位置（文字単位）
    pub cursor: usize,
    /// プロンプト右側に表示される補完候補ヒント文字列
    pub completions_hint: Option<String>,
    /// 補完時の基準ディレクトリプレフィックス（例: `"src/"`）
    pub completion_base_dir: Option<String>,
    /// マッチした補完候補の一覧
    pub completion_candidates: Vec<String>,
    /// サイクル補完で現在選択中の候補インデックス
    pub completion_index: Option<usize>,
}

/// 選択範囲（リージョン）の選択モード。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum SelectionMode {
    /// 通常の連続テキスト選択モード
    Normal,
    /// 矩形選択モード（将来の矩形編集用）
    Rectangle,
}

/// 選択範囲（リージョン）の状態を管理する構造体。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// マークされた開始点座標 (row, col)
    pub mark: (usize, usize),
    /// 選択モード
    pub mode: SelectionMode,
}

/// `recenter-top-bottom` (`C-l`) による画面内配置位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecenterPosition {
    /// 画面中央
    Center,
    /// 画面最上部
    Top,
    /// 画面最下部
    Bottom,
}

/// テキストエディタの全体状態を管理するメイン構造体。
pub struct Editor {
    /// 編集中のテキストバッファ
    pub buffer: Buffer,
    /// バッファ内のカーソル行位置（0-indexed）
    pub cursor_row: usize,
    /// バッファ内のカーソル列位置（0-indexed, 文字単位）
    pub cursor_col: usize,
    /// 画面上端に表示されているバッファの開始行（スクロールオフセット）
    pub scroll_row: usize,
    /// 画面左端に表示されているバッファの開始列（横スクロールオフセット）
    pub scroll_col: usize,
    /// エディタ描画領域の行数（高さ）
    pub page_height: usize,
    /// 現在のプレフィックスキー入力状態
    pub prefix: PrefixKey,
    /// アクティブなミニバッファプロンプト（存在する場合）
    pub prompt: Option<PromptState>,
    /// 最下行エコーエリアに表示する通知メッセージ
    pub message: Option<String>,
    /// エディタの終了フラグ
    pub should_quit: bool,
    /// 構文ハイライトとテーマのレジストリ
    pub syntax_registry: SyntaxRegistry,
    /// 現在アクティブな選択範囲（マークが設定されていない場合は `None`）
    pub selection: Option<Selection>,
    /// コピー・カットされたテキストを保持するキルリング
    pub kill_ring: Vec<String>,
    /// コピー・カットされた矩形テキストを保持する矩形キルリング
    pub killed_rectangle: Option<Vec<String>>,
    /// 直前のコマンドがキル操作だったかどうかのフラグ（連続キル時の結合に使用）
    pub last_command_was_kill: bool,
    /// 直前の recenter-top-bottom (`C-l`) コマンドで設定された配置位置（連続実行時のサイクル判定用）
    pub last_recenter_position: Option<RecenterPosition>,
    /// Rhai プラグイン・スクリプトエンジン
    pub plugin_engine: PluginEngine,
    /// インクリメンタル検索の実行状態（検索中のみ `Some`）
    pub search_state: Option<SearchState>,
    /// 直前に実行された検索クエリ文字列（`C-s C-s` / `C-r C-r` での再利用に使用）
    pub last_search_query: Option<String>,
}

impl Editor {
    /// 指定された [`Buffer`] を保持する新しい [`Editor`] インスタンスを初期化し、設定スクリプトが存在する場合はロードします。
    pub fn new(buffer: Buffer) -> Self {
        let mut plugin_engine = PluginEngine::new();
        let config_path = PluginEngine::default_config_path();

        let mut init_message = Some(
            "Welcome to Relic! (C-x C-f: Find, C-x C-s: Save, C-x C-c: Quit, M-x: Eval Rhai)"
                .into(),
        );

        if config_path.exists()
            && let Err(e) = plugin_engine.load_file(&config_path)
        {
            init_message = Some(format!("Config error: {}", e));
        }

        let mut editor = Self {
            buffer,
            cursor_row: 0,
            cursor_col: 0,
            scroll_row: 0,
            scroll_col: 0,
            page_height: 24,
            prefix: PrefixKey::None,
            prompt: None,
            message: init_message,
            should_quit: false,
            syntax_registry: SyntaxRegistry::new(),
            selection: None,
            kill_ring: Vec::new(),
            killed_rectangle: None,
            last_command_was_kill: false,
            last_recenter_position: None,
            plugin_engine,
            search_state: None,
            last_search_query: None,
        };

        editor.apply_script_commands();
        editor
    }

    /// エディタの現在のカーソル・行状態を Rhai プラグインエンジンに同期します。
    pub fn sync_editor_context(&self) {
        let current_line = if self.cursor_row < self.buffer.len_lines() {
            let line_rope = self.buffer.rope.line(self.cursor_row);
            let full_str = line_rope.to_string();
            full_str.trim_end_matches(['\r', '\n']).to_string()
        } else {
            String::new()
        };
        self.plugin_engine
            .update_context(crate::plugin::EditorContext {
                cursor_row: self.cursor_row,
                cursor_col: self.cursor_col,
                current_line,
                total_lines: self.buffer.len_lines(),
            });
    }

    /// スクリプトで定義されたカスタム関数を実行し、エディタ操作を反映します。
    pub fn execute_script_fn(&mut self, fn_name: &str) {
        self.last_command_was_kill = false;
        self.sync_editor_context();
        if let Err(e) = self.plugin_engine.call_fn(fn_name, ()) {
            self.message = Some(format!("Error in {}: {}", fn_name, e));
        } else {
            self.apply_script_commands();
        }
    }

    /// キー入力イベントを受け取り、プロンプト入力または通常のエディタ操作へディスパッチします。
    pub fn handle_key_event(&mut self, key: KeyEvent) {
        let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let is_alt = key.modifiers.contains(KeyModifiers::ALT);

        // C-l 以外のキー入力時は recenter サイクルをリセット
        let is_recenter = self.prompt.is_none()
            && self.prefix == PrefixKey::None
            && is_ctrl
            && !is_alt
            && key.code == KeyCode::Char('l');
        if !is_recenter {
            self.last_recenter_position = None;
        }

        // 1. If currently inside a Minibuffer prompt
        if self.prompt.is_some() {
            self.handle_prompt_key(key, is_ctrl);
            return;
        }

        // 2. Custom Keybinding check (defined via bind_key / define_key)
        if let Some(key_str) = key_event_to_string(&self.prefix, &key)
            && let Some(fn_name) = self.plugin_engine.lookup_keybinding(&key_str)
        {
            self.prefix = PrefixKey::None;
            self.execute_script_fn(&fn_name);
            return;
        }

        // 3. Normal Editor key handling
        match self.prefix {
            PrefixKey::None => {
                // ASCII 0x1F (Unit Separator = Ctrl+/ or Ctrl+_)
                if key.code == KeyCode::Char('\x1f') || key.code == KeyCode::Char('\u{001f}') {
                    self.undo();
                    return;
                }

                if is_alt {
                    match key.code {
                        KeyCode::Char('w') => self.kill_ring_save(),
                        KeyCode::Char('x') => self.request_eval_rhai(),
                        KeyCode::Char('v') => self.page_up(),
                        KeyCode::Char('_') | KeyCode::Char('-') => self.redo(),
                        _ => {}
                    }
                } else if is_ctrl {
                    match key.code {
                        // Mark / Selection (C-SPC / C-@)
                        KeyCode::Char(' ') | KeyCode::Char('@') | KeyCode::Char('\0') => {
                            self.set_mark_command()
                        }

                        // Copy / Cut / Paste
                        KeyCode::Char('w') => self.kill_region(),
                        KeyCode::Char('y') => self.yank(),

                        // Undo: ターミナルVT100規格では ASCII 0x1F (C-/, C-_, C-7) が Undo に対応
                        // (Crossterm は 0x1F を Char('7') + CONTROL または Char('_') としてデコードする)
                        KeyCode::Char('/')
                        | KeyCode::Char('_')
                        | KeyCode::Char('7')
                        | KeyCode::Char('\x1f') => self.undo(),

                        // Incremental Search (isearch-forward / isearch-backward)
                        KeyCode::Char('s') => self.start_search(SearchDirection::Forward),
                        KeyCode::Char('r') => self.start_search(SearchDirection::Backward),

                        // Emacs basic navigation & editing
                        KeyCode::Char('n') => self.move_down(),
                        KeyCode::Char('p') => self.move_up(),
                        KeyCode::Char('f') => self.move_right(),
                        KeyCode::Char('b') => self.move_left(),
                        KeyCode::Char('a') => self.move_to_bol(),
                        KeyCode::Char('e') => self.move_to_eol(),
                        KeyCode::Char('l') => self.recenter_top_bottom(),
                        KeyCode::Char('v') => self.page_down(),
                        KeyCode::Char('d') => self.delete_char(),
                        KeyCode::Char('h') => self.delete_backspace(),
                        KeyCode::Char('k') => self.kill_line(),
                        KeyCode::Char('x') => {
                            self.prefix = PrefixKey::CtrlX;
                            self.message = Some("C-x".into());
                        }
                        KeyCode::Char('g') => self.cancel_current_operation(),
                        _ => {
                            self.message = Some(format!(
                                "C-{} is undefined",
                                match key.code {
                                    KeyCode::Char(c) => c.to_string(),
                                    _ => "?".into(),
                                }
                            ));
                        }
                    }
                } else {
                    match key.code {
                        KeyCode::Null => self.set_mark_command(),
                        KeyCode::Up => self.move_up(),
                        KeyCode::Down => self.move_down(),
                        KeyCode::Left => self.move_left(),
                        KeyCode::Right => self.move_right(),
                        KeyCode::Home => self.move_to_bol(),
                        KeyCode::End => self.move_to_eol(),
                        KeyCode::PageDown => self.page_down(),
                        KeyCode::PageUp => self.page_up(),
                        KeyCode::Backspace => self.delete_backspace(),
                        KeyCode::Delete => self.delete_char(),
                        KeyCode::Enter => self.insert_newline(),
                        KeyCode::Tab => {
                            for _ in 0..4 {
                                self.insert_char(' ');
                            }
                        }
                        KeyCode::Char(c) => self.insert_char(c),
                        KeyCode::Esc => {
                            self.prefix = PrefixKey::Meta;
                            self.message = Some("ESC-".into());
                        }
                        _ => {}
                    }
                }
            }
            PrefixKey::CtrlX => {
                self.prefix = PrefixKey::None;
                if is_ctrl {
                    match key.code {
                        KeyCode::Char('f') => self.request_find_file(),
                        KeyCode::Char('s') => self.request_save(),
                        KeyCode::Char('w') => self.request_write_file(),
                        KeyCode::Char('u') => self.undo(),
                        KeyCode::Char('c') => self.request_quit(),
                        KeyCode::Char('g') => self.cancel_current_operation(),
                        _ => {
                            self.message = Some(format!(
                                "C-x C-{} is undefined",
                                match key.code {
                                    KeyCode::Char(c) => c.to_string(),
                                    _ => "?".into(),
                                }
                            ));
                        }
                    }
                } else {
                    match key.code {
                        KeyCode::Char('f') => self.request_find_file(),
                        KeyCode::Char('s') => self.request_save(),
                        KeyCode::Char('w') => self.request_write_file(),
                        KeyCode::Char('u') => self.undo(),
                        KeyCode::Char('c') => self.request_quit(),
                        KeyCode::Char('r') => {
                            self.prefix = PrefixKey::CtrlXR;
                            self.message = Some("C-x r".into());
                        }
                        KeyCode::Char('g') | KeyCode::Esc => self.cancel_current_operation(),
                        _ => {
                            self.message = Some(format!(
                                "C-x {} is undefined",
                                match key.code {
                                    KeyCode::Char(c) => c.to_string(),
                                    _ => "?".into(),
                                }
                            ));
                        }
                    }
                }
            }
            PrefixKey::CtrlXR => {
                self.prefix = PrefixKey::None;
                if is_ctrl {
                    match key.code {
                        KeyCode::Char('g') => self.cancel_current_operation(),
                        _ => {
                            self.message = Some(format!(
                                "C-x r C-{} is undefined",
                                match key.code {
                                    KeyCode::Char(c) => c.to_string(),
                                    _ => "?".into(),
                                }
                            ));
                        }
                    }
                } else {
                    match key.code {
                        KeyCode::Char('k') => self.kill_rectangle(),
                        KeyCode::Char('y') => self.yank_rectangle(),
                        KeyCode::Char('d') => self.delete_rectangle(),
                        KeyCode::Char('c') => self.clear_rectangle(),
                        KeyCode::Char('o') => self.open_rectangle(),
                        KeyCode::Char('t') => self.request_string_rectangle(),
                        KeyCode::Char('g') | KeyCode::Esc => self.cancel_current_operation(),
                        _ => {
                            self.message = Some(format!(
                                "C-x r {} is undefined",
                                match key.code {
                                    KeyCode::Char(c) => c.to_string(),
                                    _ => "?".into(),
                                }
                            ));
                        }
                    }
                }
            }
            PrefixKey::Meta => {
                self.prefix = PrefixKey::None;
                match key.code {
                    KeyCode::Char('w') => self.kill_ring_save(),
                    KeyCode::Char('x') => self.request_eval_rhai(),
                    KeyCode::Char('v') => self.page_up(),
                    KeyCode::Char('_') | KeyCode::Char('-') => self.redo(),
                    KeyCode::Char('g') | KeyCode::Esc => self.cancel_current_operation(),
                    _ => {
                        self.message = Some(format!(
                            "ESC {} is undefined",
                            match key.code {
                                KeyCode::Char(c) => c.to_string(),
                                _ => "?".into(),
                            }
                        ));
                    }
                }
            }
        }
    }

    /// ミニバッファプロンプト表示中のキー入力を処理します。
    fn handle_prompt_key(&mut self, key: KeyEvent, is_ctrl: bool) {
        let prompt_type = self.prompt.as_ref().map(|p| p.prompt_type.clone());

        match prompt_type {
            Some(PromptType::ConfirmQuit) => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.prompt = None;
                    self.should_quit = true;
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.prompt = None;
                    self.message = Some("Cancelled".into());
                }
                KeyCode::Char('g') if is_ctrl => {
                    self.prompt = None;
                    self.message = Some("Cancelled".into());
                }
                _ => {
                    self.message = Some("Please answer y or n.".into());
                }
            },
            Some(PromptType::ConfirmOverwrite(target_path)) => {
                // Confirm Overwrite dialog: Y / N
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') => {
                        self.prompt = None;
                        self.do_save_to(&target_path);
                    }
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                        self.prompt = None;
                        self.message = Some("Cancelled".into());
                    }
                    KeyCode::Char('g') if is_ctrl => {
                        self.prompt = None;
                        self.message = Some("Cancelled".into());
                    }
                    _ => {
                        self.message = Some("Please answer y or n.".into());
                    }
                }
            }
            Some(PromptType::SaveAs)
            | Some(PromptType::FindFile)
            | Some(PromptType::EvalRhai)
            | Some(PromptType::StringRectangle { .. }) => {
                if is_ctrl {
                    match key.code {
                        KeyCode::Char('g') => {
                            self.prompt = None;
                            self.message = Some("Quit".into());
                        }
                        KeyCode::Char('h') => {
                            self.prompt_backspace();
                        }
                        KeyCode::Char('i') => {
                            // Ctrl+I is Tab
                            self.prompt_complete(false);
                        }
                        KeyCode::Char('n')
                            if self
                                .prompt
                                .as_ref()
                                .and_then(|p| p.completion_index)
                                .is_some() =>
                        {
                            self.prompt_complete(false);
                        }
                        KeyCode::Char('p')
                            if self
                                .prompt
                                .as_ref()
                                .and_then(|p| p.completion_index)
                                .is_some() =>
                        {
                            self.prompt_complete(true);
                        }
                        KeyCode::Char('a') => {
                            if let Some(ref mut p) = self.prompt {
                                p.cursor = 0;
                                p.completions_hint = None;
                                p.completion_index = None;
                            }
                        }
                        KeyCode::Char('e') => {
                            if let Some(ref mut p) = self.prompt {
                                p.cursor = p.input.chars().count();
                                p.completions_hint = None;
                                p.completion_index = None;
                            }
                        }
                        KeyCode::Char('b') => {
                            self.prompt_move_left();
                        }
                        KeyCode::Char('f') => {
                            self.prompt_move_right();
                        }
                        _ => {}
                    }
                } else {
                    match key.code {
                        KeyCode::Tab => {
                            self.prompt_complete(false);
                        }
                        KeyCode::BackTab => {
                            self.prompt_complete(true);
                        }
                        KeyCode::Down
                            if self
                                .prompt
                                .as_ref()
                                .and_then(|p| p.completion_index)
                                .is_some() =>
                        {
                            self.prompt_complete(false);
                        }
                        KeyCode::Up
                            if self
                                .prompt
                                .as_ref()
                                .and_then(|p| p.completion_index)
                                .is_some() =>
                        {
                            self.prompt_complete(true);
                        }
                        KeyCode::Enter => {
                            self.confirm_prompt();
                        }
                        KeyCode::Esc => {
                            self.prompt = None;
                            self.message = Some("Quit".into());
                        }
                        KeyCode::Backspace => {
                            self.prompt_backspace();
                        }
                        KeyCode::Left => {
                            self.prompt_move_left();
                        }
                        KeyCode::Right => {
                            self.prompt_move_right();
                        }
                        KeyCode::Home => {
                            if let Some(ref mut p) = self.prompt {
                                p.cursor = 0;
                                p.completions_hint = None;
                                p.completion_index = None;
                            }
                        }
                        KeyCode::End => {
                            if let Some(ref mut p) = self.prompt {
                                p.cursor = p.input.chars().count();
                                p.completions_hint = None;
                                p.completion_index = None;
                            }
                        }
                        KeyCode::Char(c) => {
                            self.prompt_insert_char(c);
                        }
                        _ => {}
                    }
                }
            }
            Some(PromptType::Search) => {
                let is_alt = key.modifiers.contains(KeyModifiers::ALT);
                if is_ctrl {
                    match key.code {
                        KeyCode::Char('s') => {
                            self.repeat_search(SearchDirection::Forward);
                        }
                        KeyCode::Char('r') => {
                            self.repeat_search(SearchDirection::Backward);
                        }
                        KeyCode::Char('g') => {
                            self.cancel_search();
                        }
                        KeyCode::Char('h') => {
                            self.search_backspace();
                        }
                        KeyCode::Char('y') => {
                            if let Some(yanked) = self.kill_ring.last().cloned() {
                                for ch in yanked.chars() {
                                    self.prompt_insert_char(ch);
                                }
                                let anchor = self.current_search_anchor();
                                self.update_search_from_anchor(anchor, true);
                            }
                        }
                        _ => {
                            self.finish_search();
                            self.handle_key_event(key);
                        }
                    }
                } else if is_alt {
                    self.finish_search();
                    self.handle_key_event(key);
                } else {
                    match key.code {
                        KeyCode::Enter => {
                            self.finish_search();
                        }
                        KeyCode::Esc => {
                            self.cancel_search();
                        }
                        KeyCode::Backspace => {
                            self.search_backspace();
                        }
                        KeyCode::Char(c) => {
                            self.prompt_insert_char(c);
                            let anchor = self.current_search_anchor();
                            self.update_search_from_anchor(anchor, true);
                        }
                        _ => {
                            self.finish_search();
                            self.handle_key_event(key);
                        }
                    }
                }
            }
            None => {}
        }
    }

    /// ミニバッファでのTab補完および候補の順繰りサイクル選択を実行します。
    fn prompt_complete(&mut self, reverse: bool) {
        let Some(ref mut p) = self.prompt else {
            return;
        };

        if !p.completion_candidates.is_empty()
            && let Some(idx) = p.completion_index
        {
            // 既に補完サイクル中の場合：次/前の候補へ進む
            let total = p.completion_candidates.len();
            let next_idx = if reverse {
                if idx == 0 { total - 1 } else { idx - 1 }
            } else {
                (idx + 1) % total
            };

            let base_dir = p.completion_base_dir.as_deref().unwrap_or("");
            p.input = format!("{}{}", base_dir, p.completion_candidates[next_idx]);
            p.cursor = p.input.chars().count();
            p.completion_index = Some(next_idx);

            let preview = format_candidates_hint(&p.completion_candidates, next_idx);
            p.completions_hint = Some(preview);
            return;
        }

        // 初回補完
        let res = complete_path(&p.input);
        if res.candidates.is_empty() {
            p.completions_hint = Some("[No match]".into());
            p.completion_candidates.clear();
            p.completion_index = None;
            return;
        }

        if res.candidates.len() == 1 {
            if let Some(completed) = res.completed {
                p.input = completed;
                p.cursor = p.input.chars().count();
            }
            p.completions_hint = Some("[Sole completion]".into());
            p.completion_candidates.clear();
            p.completion_index = None;
            return;
        }

        // 複数候補がある場合
        if let Some(completed) = res.completed {
            // LCP で文字列が進む場合
            p.input = completed;
            p.cursor = p.input.chars().count();
            let preview = res.candidates.join("  ");
            p.completions_hint = Some(format!("[{}]", preview));
            p.completion_base_dir = Some(res.raw_dir_part);
            p.completion_candidates = res.candidates;
            p.completion_index = None;
        } else {
            // LCP では進まない（または既に最長）場合 -> 最初の候補を選択してサイクル開始
            let first_idx = 0;
            let base_dir = &res.raw_dir_part;
            p.input = format!("{}{}", base_dir, res.candidates[first_idx]);
            p.cursor = p.input.chars().count();
            p.completion_base_dir = Some(res.raw_dir_part);
            p.completion_index = Some(first_idx);
            let preview = format_candidates_hint(&res.candidates, first_idx);
            p.completions_hint = Some(preview);
            p.completion_candidates = res.candidates;
        }
    }

    /// ミニバッファプロンプト内のカーソルを1文字左へ移動します。
    fn prompt_move_left(&mut self) {
        if let Some(ref mut p) = self.prompt {
            p.cursor = p.cursor.saturating_sub(1);
            p.completions_hint = None;
            p.completion_index = None;
        }
    }

    /// ミニバッファプロンプト内のカーソルを1文字右へ移動します。
    fn prompt_move_right(&mut self) {
        if let Some(ref mut p) = self.prompt {
            let max = p.input.chars().count();
            if p.cursor < max {
                p.cursor += 1;
            }
            p.completions_hint = None;
            p.completion_index = None;
        }
    }

    /// ミニバッファプロンプトに1文字挿入します。
    fn prompt_insert_char(&mut self, c: char) {
        if let Some(ref mut p) = self.prompt {
            let mut chars: Vec<char> = p.input.chars().collect();
            chars.insert(p.cursor, c);
            p.input = chars.into_iter().collect();
            p.cursor += 1;
            p.completions_hint = None;
            p.completion_index = None;
            p.completion_candidates.clear();
        }
    }

    /// ミニバッファプロンプトでカーソル直前の1文字を削除します。
    fn prompt_backspace(&mut self) {
        if let Some(ref mut p) = self.prompt
            && p.cursor > 0
        {
            let mut chars: Vec<char> = p.input.chars().collect();
            chars.remove(p.cursor - 1);
            p.input = chars.into_iter().collect();
            p.cursor -= 1;
            p.completions_hint = None;
            p.completion_index = None;
            p.completion_candidates.clear();
        }
    }

    /// ミニバッファプロンプトでEnterが押されたときに、入力された内容を確定して対応アクションを実行します。
    fn confirm_prompt(&mut self) {
        if let Some(prompt) = self.prompt.take() {
            match prompt.prompt_type {
                PromptType::SaveAs => {
                    let trimmed = prompt.input.trim();
                    if trimmed.is_empty() {
                        self.message = Some("No file name specified".into());
                        return;
                    }

                    let expanded = expand_tilde(trimmed);
                    let target_path = Path::new(&expanded);

                    if target_path.exists() {
                        self.prompt = Some(PromptState {
                            prompt_type: PromptType::ConfirmOverwrite(trimmed.to_string()),
                            label: format!("File '{}' exists; overwrite? (y or n) ", trimmed),
                            input: String::new(),
                            cursor: 0,
                            completions_hint: None,
                            completion_base_dir: None,
                            completion_candidates: Vec::new(),
                            completion_index: None,
                        });
                    } else {
                        self.do_save_to(trimmed);
                    }
                }
                PromptType::FindFile => {
                    let trimmed = prompt.input.trim();
                    if trimmed.is_empty() {
                        self.message = Some("No file name specified".into());
                        return;
                    }

                    let expanded = expand_tilde(trimmed);
                    let target_path = PathBuf::from(&expanded);

                    match Buffer::open(&target_path) {
                        Ok(new_buf) => {
                            let is_new = !target_path.exists();
                            self.buffer = new_buf;
                            self.cursor_row = 0;
                            self.cursor_col = 0;
                            self.scroll_row = 0;
                            self.scroll_col = 0;
                            if is_new {
                                self.message = Some(format!("(New file) {}", trimmed));
                            } else {
                                self.message = Some(format!("Read {}", trimmed));
                            }
                        }
                        Err(e) => {
                            self.message = Some(format!("Error opening file: {}", e));
                        }
                    }
                }
                PromptType::EvalRhai => {
                    let trimmed = prompt.input.trim();
                    if trimmed.is_empty() {
                        self.message = Some("No expression specified".into());
                        return;
                    }
                    self.sync_editor_context();
                    let mut scope = rhai::Scope::new();
                    let res = self
                        .plugin_engine
                        .engine
                        .eval_with_scope::<rhai::Dynamic>(&mut scope, trimmed);
                    self.apply_script_commands();
                    match res {
                        Ok(val) => {
                            if self.message.is_none() && !val.is_unit() {
                                self.message = Some(format!("=> {}", val));
                            }
                        }
                        Err(err) => {
                            self.message = Some(format!("Error: {}", err));
                        }
                    }
                }
                PromptType::StringRectangle { start, end } => {
                    let (new_row, new_col) =
                        self.buffer.string_rectangle(start, end, &prompt.input);
                    self.cursor_row = new_row;
                    self.cursor_col = new_col;
                    self.selection = None;
                    self.clamp_cursor_col();
                    self.message = None;
                }
                PromptType::ConfirmOverwrite(_) | PromptType::ConfirmQuit | PromptType::Search => {}
            }
        }
    }

    /// ミニバッファを開いて Rhai スクリプト式の評価（`M-x` / `ESC x`）を要求します。
    pub fn request_eval_rhai(&mut self) {
        self.prompt = Some(PromptState {
            prompt_type: PromptType::EvalRhai,
            label: "Eval Rhai (M-x): ".into(),
            input: String::new(),
            cursor: 0,
            completions_hint: None,
            completion_base_dir: None,
            completion_candidates: Vec::new(),
            completion_index: None,
        });
        self.message = None;
    }

    /// インクリメンタル検索（`C-s` 前方検索 / `C-r` 後方検索）を開始します。
    pub fn start_search(&mut self, direction: SearchDirection) {
        self.last_command_was_kill = false;
        let origin_cursor = (self.cursor_row, self.cursor_col);
        let origin_scroll = (self.scroll_row, self.scroll_col);

        self.search_state = Some(SearchState {
            origin_cursor,
            origin_scroll,
            direction,
            current_match: None,
            wrapped: false,
        });

        self.prompt = Some(PromptState {
            prompt_type: PromptType::Search,
            label: Self::format_search_label(direction, false, false),
            input: String::new(),
            cursor: 0,
            completions_hint: None,
            completion_base_dir: None,
            completion_candidates: Vec::new(),
            completion_index: None,
        });
        self.message = None;
    }

    /// インクリメンタル検索中に `C-s` または `C-r` が押された際、直前のクエリ復元または次/前のマッチへの移動を行います。
    pub fn repeat_search(&mut self, direction: SearchDirection) {
        let input_empty = self
            .prompt
            .as_ref()
            .map(|p| p.input.is_empty())
            .unwrap_or(true);

        if input_empty && let Some(last_query) = self.last_search_query.clone() {
            if let Some(ref mut p) = self.prompt {
                p.input = last_query;
                p.cursor = p.input.chars().count();
            }
            if let Some(ref mut s) = self.search_state {
                s.direction = direction;
            }
            let anchor = self.current_search_anchor();
            self.update_search_from_anchor(anchor, false);
            return;
        }

        if let Some(ref mut s) = self.search_state {
            s.direction = direction;
        }

        let anchor = self.current_search_anchor();
        self.update_search_from_anchor(anchor, false);
    }

    /// インクリメンタル検索の起点となる現在アンカー位置 `(row, col)` を取得します。
    fn current_search_anchor(&self) -> (usize, usize) {
        self.search_state
            .as_ref()
            .and_then(|s| s.current_match)
            .or_else(|| self.search_state.as_ref().map(|s| s.origin_cursor))
            .unwrap_or((self.cursor_row, self.cursor_col))
    }

    /// インクリメンタル検索中にバックスペースで1文字削除し、検索開始位置から再検索します。
    fn search_backspace(&mut self) {
        self.prompt_backspace();
        let origin = self
            .search_state
            .as_ref()
            .map(|s| s.origin_cursor)
            .unwrap_or((self.cursor_row, self.cursor_col));
        self.update_search_from_anchor(origin, true);
    }

    /// 指定した基準位置 `anchor` から現在の検索クエリ・検索方向でバッファを検索し、カーソルとプロンプト表示を更新します。
    fn update_search_from_anchor(&mut self, anchor: (usize, usize), inclusive: bool) {
        let query = match self.prompt.as_ref() {
            Some(p) => p.input.clone(),
            None => return,
        };
        let Some(ref mut state) = self.search_state else {
            return;
        };
        let direction = state.direction;

        if query.is_empty() {
            let (orig_row, orig_col) = state.origin_cursor;
            state.current_match = None;
            state.wrapped = false;
            self.cursor_row = orig_row;
            self.cursor_col = orig_col;
            self.clamp_cursor_col();
            if let Some(ref mut p) = self.prompt {
                p.label = Self::format_search_label(direction, false, false);
            }
            return;
        }

        let found = match direction {
            SearchDirection::Forward => self
                .buffer
                .search_forward(&query, anchor.0, anchor.1, inclusive),
            SearchDirection::Backward => self
                .buffer
                .search_backward(&query, anchor.0, anchor.1, inclusive),
        };

        if let Some(res) = found {
            state.current_match = Some(res.pos);
            if res.wrapped {
                state.wrapped = true;
            }
            let is_wrapped = state.wrapped;
            self.cursor_row = res.pos.0;
            self.cursor_col = res.pos.1;
            self.clamp_cursor_col();
            if let Some(ref mut p) = self.prompt {
                p.label = Self::format_search_label(direction, false, is_wrapped);
            }
        } else {
            state.current_match = None;
            let is_wrapped = state.wrapped;
            if let Some(ref mut p) = self.prompt {
                p.label = Self::format_search_label(direction, true, is_wrapped);
            }
        }
    }

    /// インクリメンタル検索を確定して終了し、カーソルを現在のマッチ位置に残します（`Enter` または移動キー押下時）。
    pub fn finish_search(&mut self) {
        if let Some(prompt) = self.prompt.take()
            && !prompt.input.is_empty()
        {
            self.last_search_query = Some(prompt.input);
        }
        self.search_state = None;
        self.message = None;
    }

    /// インクリメンタル検索をキャンセルし、検索開始前のカーソル位置とスクロール位置を復元します（`C-g` / `ESC`）。
    pub fn cancel_search(&mut self) {
        if let Some(state) = self.search_state.take() {
            self.cursor_row = state.origin_cursor.0;
            self.cursor_col = state.origin_cursor.1;
            self.scroll_row = state.origin_scroll.0;
            self.scroll_col = state.origin_scroll.1;
            self.clamp_cursor_col();
        }
        self.prompt = None;
        self.message = Some("Quit".into());
    }

    /// インクリメンタル検索の状態に応じたプロンプトラベル文字列を生成します。
    fn format_search_label(direction: SearchDirection, failing: bool, wrapped: bool) -> String {
        let mut prefix = String::new();
        if failing {
            prefix.push_str("Failing ");
        }
        if wrapped {
            prefix.push_str("Wrapped ");
        }
        match direction {
            SearchDirection::Forward => format!("{}I-search: ", prefix),
            SearchDirection::Backward => format!("{}I-search backward: ", prefix),
        }
    }

    /// プラグインエンジンから発行された操作コマンド（メッセージ、テキスト挿入、カーソル移動）をエディタに適用します。
    pub fn apply_script_commands(&mut self) {
        let cmds = self.plugin_engine.take_commands();
        if let Some(msg) = cmds.message {
            self.message = Some(msg);
        }
        for text in cmds.inserts {
            let (new_row, new_col) =
                self.buffer
                    .insert_str(self.cursor_row, self.cursor_col, &text);
            self.cursor_row = new_row;
            self.cursor_col = new_col;
            self.clamp_cursor_col();
        }
        if let Some((row, col)) = cmds.cursor_move {
            let total = self.buffer.len_lines();
            self.cursor_row = row.min(total.saturating_sub(1));
            self.cursor_col = col;
            self.clamp_cursor_col();
        }
    }

    /// 指定パスへのバッファ保存を実行し、結果メッセージを設定します。
    fn do_save_to(&mut self, path: &str) {
        match self.buffer.save_to(path) {
            Ok(()) => {
                self.message = Some(format!("Wrote {}", path));
            }
            Err(e) => {
                self.message = Some(format!("Error saving file: {}", e));
            }
        }
    }

    /// エディタの終了を要求します。未保存の変更がある場合は確認プロンプトを表示します。
    pub fn request_quit(&mut self) {
        if self.buffer.is_modified {
            self.prompt = Some(PromptState {
                prompt_type: PromptType::ConfirmQuit,
                label: "Modified buffer has unsaved changes. Quit anyway? (y or n) ".into(),
                input: String::new(),
                cursor: 0,
                completions_hint: None,
                completion_base_dir: None,
                completion_candidates: Vec::new(),
                completion_index: None,
            });
            self.message = None;
        } else {
            self.should_quit = true;
        }
    }

    /// ファイルオープンプロンプト（`Find file: `）を開始します。
    pub fn request_find_file(&mut self) {
        let default_input = if let Some(ref p) = self.buffer.path {
            if let Some(parent) = p.parent() {
                let s = parent.to_string_lossy();
                if s.is_empty() || s == "." {
                    String::new()
                } else {
                    format!("{}/", s)
                }
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        let len = default_input.chars().count();
        self.prompt = Some(PromptState {
            prompt_type: PromptType::FindFile,
            label: "Find file: ".into(),
            input: default_input,
            cursor: len,
            completions_hint: None,
            completion_base_dir: None,
            completion_candidates: Vec::new(),
            completion_index: None,
        });
        self.message = None;
    }

    /// ファイル保存を要求します。ファイルパスが未設定の場合は `Save file as: ` プロンプトを開きます。
    pub fn request_save(&mut self) {
        if self.buffer.path.is_some() {
            self.save_file();
        } else {
            self.prompt = Some(PromptState {
                prompt_type: PromptType::SaveAs,
                label: "Save file as: ".into(),
                input: String::new(),
                cursor: 0,
                completions_hint: None,
                completion_base_dir: None,
                completion_candidates: Vec::new(),
                completion_index: None,
            });
            self.message = None;
        }
    }

    /// 名前を付けて保存プロンプト（`Write file: `）を開始します。
    pub fn request_write_file(&mut self) {
        let default_input = self
            .buffer
            .path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let len = default_input.chars().count();
        self.prompt = Some(PromptState {
            prompt_type: PromptType::SaveAs,
            label: "Write file: ".into(),
            input: default_input,
            cursor: len,
            completions_hint: None,
            completion_base_dir: None,
            completion_candidates: Vec::new(),
            completion_index: None,
        });
        self.message = None;
    }

    /// 現在のファイルパスにバッファを保存します。
    pub fn save_file(&mut self) {
        match self.buffer.save() {
            Ok(()) => {
                let name = self
                    .buffer
                    .path
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "[No Name]".into());
                self.message = Some(format!("Wrote {}", name));
            }
            Err(e) => {
                self.message = Some(format!("Error saving file: {}", e));
            }
        }
    }

    /// カーソル位置に1文字挿入します。
    pub fn insert_char(&mut self, c: char) {
        self.last_command_was_kill = false;
        self.last_recenter_position = None;
        let (new_row, new_col) = self.buffer.insert_char(self.cursor_row, self.cursor_col, c);
        self.cursor_row = new_row;
        self.cursor_col = new_col;
        self.message = None;
    }

    /// カーソル位置に改行を挿入し、カーソルを次行の先頭へ移動します。
    pub fn insert_newline(&mut self) {
        self.last_command_was_kill = false;
        self.last_recenter_position = None;
        let (new_row, new_col) = self.buffer.insert_newline(self.cursor_row, self.cursor_col);
        self.cursor_row = new_row;
        self.cursor_col = new_col;
        self.message = None;
    }

    /// カーソル直前の文字を削除（バックスペース）します。
    pub fn delete_backspace(&mut self) {
        self.last_command_was_kill = false;
        self.last_recenter_position = None;
        if let Some((new_row, new_col)) = self
            .buffer
            .delete_backspace(self.cursor_row, self.cursor_col)
        {
            self.cursor_row = new_row;
            self.cursor_col = new_col;
            self.message = None;
        }
    }

    /// カーソル位置の文字を削除（Delete）します。
    pub fn delete_char(&mut self) {
        self.last_command_was_kill = false;
        self.last_recenter_position = None;
        self.buffer.delete_char(self.cursor_row, self.cursor_col);
        self.message = None;
    }

    /// テキストをキルリングに追加します。直前の操作がキルの場合は末尾に結合（append）します。
    fn push_to_kill_ring(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        if self.last_command_was_kill && !self.kill_ring.is_empty() {
            if let Some(last) = self.kill_ring.last_mut() {
                last.push_str(&text);
            }
        } else {
            self.kill_ring.push(text);
        }
        self.last_command_was_kill = true;
    }

    /// カーソル位置から行末までの文字列を削除（Kill line）し、キルリングに追加します。
    /// 行末にカーソルがある場合は改行を削除して次行を連結します。
    pub fn kill_line(&mut self) {
        let current_line_len = self.buffer.line_len(self.cursor_row);
        if self.cursor_col >= current_line_len {
            let total_lines = self.buffer.len_lines();
            if self.cursor_row + 1 < total_lines {
                self.buffer.delete_char(self.cursor_row, self.cursor_col);
                self.push_to_kill_ring("\n".to_string());
            }
        } else {
            let char_idx = self
                .buffer
                .point_to_char_idx(self.cursor_row, self.cursor_col);
            let delete_len = current_line_len - self.cursor_col;
            let killed_text = self
                .buffer
                .rope
                .slice(char_idx..char_idx + delete_len)
                .to_string();
            self.buffer
                .delete_range(self.cursor_row, self.cursor_col, delete_len);
            self.push_to_kill_ring(killed_text);
        }
        self.message = None;
    }

    /// 直前の編集操作を取り消します（Undo）。
    pub fn undo(&mut self) {
        self.last_command_was_kill = false;
        if let Some((new_row, new_col)) = self.buffer.undo() {
            self.cursor_row = new_row;
            self.cursor_col = new_col;
            self.clamp_cursor_col();
            self.message = Some("Undo!".into());
        } else {
            self.message = Some("No further undo information".into());
        }
    }

    /// 取り消した編集操作を再実行します（Redo）。
    pub fn redo(&mut self) {
        self.last_command_was_kill = false;
        if let Some((new_row, new_col)) = self.buffer.redo() {
            self.cursor_row = new_row;
            self.cursor_col = new_col;
            self.clamp_cursor_col();
            self.message = Some("Redo!".into());
        } else {
            self.message = Some("No further redo information".into());
        }
    }

    /// 現在のカーソル位置にマークを設定、または既存のマークを解除します（`C-SPC` / `C-@`）。
    pub fn set_mark_command(&mut self) {
        self.last_command_was_kill = false;
        if self.selection.is_some() {
            self.selection = None;
            self.message = Some("Mark deactivated".into());
        } else {
            self.selection = Some(Selection {
                mark: (self.cursor_row, self.cursor_col),
                mode: SelectionMode::Normal,
            });
            self.message = Some("Mark set".into());
        }
    }

    /// 現在の操作やマーク選択をキャンセルします（`C-g` / `ESC`）。
    pub fn cancel_current_operation(&mut self) {
        self.last_command_was_kill = false;
        self.prefix = PrefixKey::None;
        let had_selection = self.selection.is_some();
        self.selection = None;
        if had_selection {
            self.message = Some("Quit (Mark deactivated)".into());
        } else {
            self.message = Some("Quit".into());
        }
    }

    /// 選択範囲のテキストをキルリングにコピーし、マークを解除します（`M-w` / `kill-ring-save`）。
    pub fn kill_ring_save(&mut self) {
        if let Some(selection) = self.selection.take() {
            let text = self
                .buffer
                .get_region_text(selection.mark, (self.cursor_row, self.cursor_col));
            if !text.is_empty() {
                self.push_to_kill_ring(text);
                self.message = Some("Copied".into());
            } else {
                self.message = Some("Region is empty".into());
            }
        } else {
            self.message = Some("The mark is not set now".into());
        }
    }

    /// 選択範囲のテキストをキルリングに保存し、バッファから切り取ります（`C-w` / `kill-region`）。
    pub fn kill_region(&mut self) {
        if let Some(selection) = self.selection.take() {
            let text = self
                .buffer
                .get_region_text(selection.mark, (self.cursor_row, self.cursor_col));
            if !text.is_empty() {
                self.push_to_kill_ring(text);
                let (new_row, new_col) = self
                    .buffer
                    .delete_region(selection.mark, (self.cursor_row, self.cursor_col));
                self.cursor_row = new_row;
                self.cursor_col = new_col;
                self.clamp_cursor_col();
                self.message = Some("Cut".into());
            } else {
                self.message = Some("Region is empty".into());
            }
        } else {
            self.message = Some("The mark is not set now".into());
        }
    }

    /// キルリング内の最新テキストを現在のカーソル位置に貼り付けます（`C-y` / `yank`）。
    pub fn yank(&mut self) {
        self.last_command_was_kill = false;
        if let Some(text) = self.kill_ring.last() {
            let text_to_insert = text.clone();
            let (new_row, new_col) =
                self.buffer
                    .insert_str(self.cursor_row, self.cursor_col, &text_to_insert);
            self.cursor_row = new_row;
            self.cursor_col = new_col;
            self.selection = None;
            self.clamp_cursor_col();
            self.message = None;
        } else {
            self.message = Some("Kill ring is empty".into());
        }
    }

    /// 選択範囲（矩形領域）を切り取って矩形キルリングに保存します（`C-x r k` / `kill-rectangle`）。
    pub fn kill_rectangle(&mut self) {
        self.last_command_was_kill = false;
        if let Some(selection) = self.selection.take() {
            let start = selection.mark;
            let end = (self.cursor_row, self.cursor_col);
            let text = self.buffer.get_rectangle_text(start, end);
            self.killed_rectangle = Some(text);
            let (new_row, new_col) = self.buffer.delete_rectangle(start, end);
            self.cursor_row = new_row;
            self.cursor_col = new_col;
            self.clamp_cursor_col();
            self.message = None;
        } else {
            self.message = Some("The mark is not set now".into());
        }
    }

    /// 選択範囲（矩形領域）を保存せずに削除します（`C-x r d` / `delete-rectangle`）。
    pub fn delete_rectangle(&mut self) {
        self.last_command_was_kill = false;
        if let Some(selection) = self.selection.take() {
            let start = selection.mark;
            let end = (self.cursor_row, self.cursor_col);
            let (new_row, new_col) = self.buffer.delete_rectangle(start, end);
            self.cursor_row = new_row;
            self.cursor_col = new_col;
            self.clamp_cursor_col();
            self.message = None;
        } else {
            self.message = Some("The mark is not set now".into());
        }
    }

    /// 選択範囲（矩形領域）の文字を空白スペースに置き換えます（`C-x r c` / `clear-rectangle`）。
    pub fn clear_rectangle(&mut self) {
        self.last_command_was_kill = false;
        if let Some(selection) = self.selection.take() {
            let start = selection.mark;
            let end = (self.cursor_row, self.cursor_col);
            let (new_row, new_col) = self.buffer.clear_rectangle(start, end);
            self.cursor_row = new_row;
            self.cursor_col = new_col;
            self.clamp_cursor_col();
            self.message = None;
        } else {
            self.message = Some("The mark is not set now".into());
        }
    }

    /// 選択範囲（矩形領域）を空白スペースで押し広げます（`C-x r o` / `open-rectangle`）。
    pub fn open_rectangle(&mut self) {
        self.last_command_was_kill = false;
        if let Some(selection) = self.selection.take() {
            let start = selection.mark;
            let end = (self.cursor_row, self.cursor_col);
            let (new_row, new_col) = self.buffer.open_rectangle(start, end);
            self.cursor_row = new_row;
            self.cursor_col = new_col;
            self.clamp_cursor_col();
            self.message = None;
        } else {
            self.message = Some("The mark is not set now".into());
        }
    }

    /// 直前に保存された矩形をカーソル位置を左上として貼り付けます（`C-x r y` / `yank-rectangle`）。
    pub fn yank_rectangle(&mut self) {
        self.last_command_was_kill = false;
        if let Some(ref rect) = self.killed_rectangle {
            let (new_row, new_col) = self
                .buffer
                .yank_rectangle((self.cursor_row, self.cursor_col), rect);
            self.cursor_row = new_row;
            self.cursor_col = new_col;
            self.selection = None;
            self.clamp_cursor_col();
            self.message = None;
        } else {
            self.message = Some("No killed rectangle".into());
        }
    }

    /// ミニバッファプロンプトを開いて矩形領域の文字列置換（`C-x r t` / `string-rectangle`）を要求します。
    pub fn request_string_rectangle(&mut self) {
        if let Some(selection) = self.selection.take() {
            let start = selection.mark;
            let end = (self.cursor_row, self.cursor_col);
            self.prompt = Some(PromptState {
                prompt_type: PromptType::StringRectangle { start, end },
                label: "String rectangle: ".to_string(),
                input: String::new(),
                cursor: 0,
                completions_hint: None,
                completion_base_dir: None,
                completion_candidates: Vec::new(),
                completion_index: None,
            });
            self.message = None;
        } else {
            self.message = Some("The mark is not set now".into());
        }
    }

    /// 指定行において選択範囲（リージョン）に含まれる列インデックス範囲 `(start_col, end_col)` を取得します。
    pub fn get_selection_range_for_line(&self, line_idx: usize) -> Option<(usize, usize)> {
        let selection = self.selection.as_ref()?;
        let (r1, c1) = selection.mark;
        let (r2, c2) = (self.cursor_row, self.cursor_col);

        match selection.mode {
            SelectionMode::Normal => {
                let (start_row, start_col, end_row, end_col) = if (r1, c1) <= (r2, c2) {
                    (r1, c1, r2, c2)
                } else {
                    (r2, c2, r1, c1)
                };

                if line_idx < start_row || line_idx > end_row {
                    None
                } else if line_idx == start_row && line_idx == end_row {
                    if start_col == end_col {
                        None
                    } else {
                        Some((start_col.min(end_col), start_col.max(end_col)))
                    }
                } else if line_idx == start_row {
                    let line_len = self.buffer.line_len(line_idx);
                    Some((start_col, line_len.max(start_col)))
                } else if line_idx == end_row {
                    Some((0, end_col))
                } else {
                    let line_len = self.buffer.line_len(line_idx);
                    Some((0, line_len))
                }
            }
            SelectionMode::Rectangle => {
                let min_row = r1.min(r2);
                let max_row = r1.max(r2);
                let min_col = c1.min(c2);
                let max_col = c1.max(c2);

                if line_idx >= min_row && line_idx <= max_row && min_col < max_col {
                    Some((min_col, max_col))
                } else {
                    None
                }
            }
        }
    }

    /// カーソルを1行上へ移動します。
    pub fn move_up(&mut self) {
        self.last_command_was_kill = false;
        self.last_recenter_position = None;
        if self.cursor_row > 0 {
            self.cursor_row -= 1;
            self.clamp_cursor_col();
        }
        self.message = None;
    }

    /// カーソルを1行下へ移動します。
    pub fn move_down(&mut self) {
        self.last_command_was_kill = false;
        self.last_recenter_position = None;
        let total_lines = self.buffer.len_lines();
        if self.cursor_row + 1 < total_lines {
            self.cursor_row += 1;
            self.clamp_cursor_col();
        }
        self.message = None;
    }

    /// カーソルを1文字左へ移動します（行頭の場合は前行の行末へ移動）。
    pub fn move_left(&mut self) {
        self.last_command_was_kill = false;
        self.last_recenter_position = None;
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
            self.clamp_cursor_col();
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
            self.cursor_col = self.buffer.line_len(self.cursor_row);
        }
        self.message = None;
    }

    /// カーソルを1文字右へ移動します（行末の場合は次行の行頭へ移動）。
    pub fn move_right(&mut self) {
        self.last_command_was_kill = false;
        self.last_recenter_position = None;
        let line_len = self.buffer.line_len(self.cursor_row);
        if self.cursor_col < line_len {
            self.cursor_col += 1;
        } else if self.cursor_row + 1 < self.buffer.len_lines() {
            self.cursor_row += 1;
            self.cursor_col = 0;
        }
        self.message = None;
    }

    /// カーソルを現在の行頭へ移動します。
    pub fn move_to_bol(&mut self) {
        self.last_command_was_kill = false;
        self.last_recenter_position = None;
        self.cursor_col = 0;
        self.message = None;
    }

    /// カーソルを現在の行末へ移動します。
    pub fn move_to_eol(&mut self) {
        self.last_command_was_kill = false;
        self.last_recenter_position = None;
        self.cursor_col = self.buffer.line_len(self.cursor_row);
        self.message = None;
    }

    /// 1画面分下へスクロールし、カーソルを移動します（Page Down / C-v）。
    pub fn page_down(&mut self) {
        self.last_command_was_kill = false;
        self.last_recenter_position = None;
        let step = self.page_height.saturating_sub(2).max(1);
        let total = self.buffer.len_lines();
        if self.cursor_row + step < total {
            self.cursor_row += step;
        } else {
            self.cursor_row = total.saturating_sub(1);
        }
        self.clamp_cursor_col();
        self.message = None;
    }

    /// 1画面分上へスクロールし、カーソルを移動します（Page Up / M-v）。
    pub fn page_up(&mut self) {
        self.last_command_was_kill = false;
        self.last_recenter_position = None;
        let step = self.page_height.saturating_sub(2).max(1);
        self.cursor_row = self.cursor_row.saturating_sub(step);
        self.clamp_cursor_col();
        self.message = None;
    }

    /// カーソル行を画面中央、最上部、最下部へ順繰りに再配置します（`C-l` / `recenter-top-bottom`）。
    pub fn recenter_top_bottom(&mut self) {
        self.last_command_was_kill = false;

        let next_pos = match self.last_recenter_position {
            None | Some(RecenterPosition::Bottom) => RecenterPosition::Center,
            Some(RecenterPosition::Center) => RecenterPosition::Top,
            Some(RecenterPosition::Top) => RecenterPosition::Bottom,
        };
        self.last_recenter_position = Some(next_pos);

        let height = self.page_height.max(1);
        let target_scroll = match next_pos {
            RecenterPosition::Center => self.cursor_row.saturating_sub(height / 2),
            RecenterPosition::Top => self.cursor_row,
            RecenterPosition::Bottom => self.cursor_row.saturating_sub(height.saturating_sub(1)),
        };

        let total_lines = self.buffer.len_lines();
        let max_scroll = total_lines.saturating_sub(1);
        let min_scroll = self.cursor_row.saturating_sub(height.saturating_sub(1));
        let max_scroll_for_cursor = self.cursor_row.min(max_scroll);
        self.scroll_row = target_scroll.clamp(min_scroll, max_scroll_for_cursor);
        self.message = None;
    }

    /// 現在の行の長さを超えないようカーソル列座標を制限します。
    fn clamp_cursor_col(&mut self) {
        let max_col = self.buffer.line_len(self.cursor_row);
        if self.cursor_col > max_col {
            self.cursor_col = max_col;
        }
    }

    /// カーソルが画面内に収まるように画面の縦横スクロールオフセットを更新します。
    fn update_scroll(&mut self, text_height: usize, text_width: usize) {
        if self.cursor_row < self.scroll_row {
            self.scroll_row = self.cursor_row;
        } else if self.cursor_row >= self.scroll_row + text_height {
            self.scroll_row = self.cursor_row - text_height + 1;
        }

        if self.cursor_col < self.scroll_col {
            self.scroll_col = self.cursor_col;
        } else if self.cursor_col >= self.scroll_col + text_width {
            self.scroll_col = self.cursor_col - text_width + 1;
        }
    }

    /// エディタ画面全体（テキスト領域・行番号・ステータスバー・ミニバッファ）をレンダリングします。
    pub fn render(&mut self, frame: &mut Frame) {
        let chunks = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(frame.area());

        let text_area = chunks[0];
        let status_area = chunks[1];
        let message_area = chunks[2];

        let total_lines = self.buffer.len_lines();
        let gutter_width = format!("{}", total_lines).len() + 2;

        let content_width = (text_area.width as usize).saturating_sub(gutter_width);
        let content_height = text_area.height as usize;

        self.page_height = content_height;
        self.update_scroll(content_height, content_width);

        let syntax_opt = self
            .buffer
            .path
            .as_ref()
            .and_then(|p| self.syntax_registry.find_syntax_for_file(p));

        let active_search_query = self
            .prompt
            .as_ref()
            .filter(|p| p.prompt_type == PromptType::Search && !p.input.is_empty())
            .map(|p| p.input.clone());
        let current_search_match = self.search_state.as_ref().and_then(|s| s.current_match);

        // 1. Text Area Rendering
        let mut lines = Vec::with_capacity(content_height);
        for i in 0..content_height {
            let line_idx = self.scroll_row + i;
            if line_idx < total_lines {
                let gutter_str = format!("{:>width$} ", line_idx + 1, width = gutter_width - 1);
                let gutter_span = Span::styled(gutter_str, Style::default().fg(Color::DarkGray));

                let line_rope = self.buffer.rope.line(line_idx);
                let full_line_str;
                let full_line_trimmed = if let Some(s) = line_rope.as_str() {
                    s.trim_end_matches(['\r', '\n'])
                } else {
                    full_line_str = line_rope.to_string();
                    full_line_str.trim_end_matches(['\r', '\n'])
                };

                // シンタックスハイライト適用
                let highlighted_spans =
                    highlight_line(full_line_trimmed, &self.syntax_registry.theme, syntax_opt);

                // 選択範囲（リージョン）ハイライト適用
                let sel_range = self.get_selection_range_for_line(line_idx);
                let styled_spans = apply_selection_to_spans(highlighted_spans, sel_range);

                // インクリメンタル検索マッチのハイライト適用
                let styled_spans = if let Some(ref query) = active_search_query {
                    let match_cols = find_matches_in_line(full_line_trimmed, query);
                    let q_len = query.chars().count();
                    let active_col = current_search_match
                        .filter(|&(r, _)| r == line_idx)
                        .map(|(_, c)| c);
                    apply_search_matches_to_spans(styled_spans, &match_cols, q_len, active_col)
                } else {
                    styled_spans
                };

                // 横スクロールに応じたスライス
                let visible_spans = slice_spans(styled_spans, self.scroll_col, content_width);

                let mut line_spans = Vec::with_capacity(1 + visible_spans.len());
                line_spans.push(gutter_span);
                line_spans.extend(visible_spans);

                lines.push(Line::from(line_spans));
            } else {
                let gutter_span = Span::styled(
                    format!("~{:>width$}", "", width = gutter_width - 1),
                    Style::default().fg(Color::DarkGray),
                );
                lines.push(Line::from(vec![gutter_span]));
            }
        }

        let text_widget = Paragraph::new(lines).block(Block::default());
        frame.render_widget(text_widget, text_area);

        // 2. Status Bar Rendering
        let file_name = self
            .buffer
            .path
            .as_ref()
            .map(|p| p.file_name().unwrap_or_default().to_string_lossy())
            .unwrap_or_else(|| std::borrow::Cow::Borrowed("[No Name]"));
        let mod_flag = if self.buffer.is_modified { " *" } else { "" };
        let mark_flag = if self.selection.is_some() {
            " [Mark]"
        } else {
            ""
        };
        let syntax_name = syntax_opt.map(|s| s.name.as_str()).unwrap_or("Plain Text");

        let status_left = format!(
            " - {}{}{} [{}]",
            file_name, mod_flag, mark_flag, syntax_name
        );
        let status_right = format!("Ln {}, Col {} ", self.cursor_row + 1, self.cursor_col + 1);

        let pad_len = (status_area.width as usize)
            .saturating_sub(status_left.chars().count() + status_right.chars().count());
        let status_text = format!("{}{:pad$}{}", status_left, "", status_right, pad = pad_len);

        let status_widget = Paragraph::new(status_text).style(
            Style::default()
                .bg(Color::Rgb(40, 44, 52))
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        );
        frame.render_widget(status_widget, status_area);

        // 3. Message Area (Echo area / Minibuffer)
        if let Some(ref prompt) = self.prompt {
            let mut spans = vec![
                Span::styled(
                    &prompt.label,
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(&prompt.input),
            ];

            if let Some(ref hint) = prompt.completions_hint {
                spans.push(Span::styled(
                    format!("  {}", hint),
                    Style::default().fg(Color::DarkGray),
                ));
            }

            let prompt_line = Line::from(spans);
            let prompt_widget = Paragraph::new(prompt_line);
            frame.render_widget(prompt_widget, message_area);

            // Cursor positioning:
            // During Incremental Search (PromptType::Search), keep the terminal cursor in the text buffer
            // just like Emacs isearch; for other prompts, place it in the minibuffer.
            if prompt.prompt_type == PromptType::Search {
                let screen_cursor_x = text_area.x
                    + gutter_width as u16
                    + (self.cursor_col.saturating_sub(self.scroll_col) as u16);
                let screen_cursor_y =
                    text_area.y + (self.cursor_row.saturating_sub(self.scroll_row) as u16);

                if screen_cursor_x < text_area.x + text_area.width
                    && screen_cursor_y < text_area.y + text_area.height
                {
                    frame.set_cursor_position(Position::new(screen_cursor_x, screen_cursor_y));
                }
            } else {
                let prompt_cursor_x =
                    message_area.x + prompt.label.len() as u16 + prompt.cursor as u16;
                if prompt_cursor_x < message_area.x + message_area.width {
                    frame.set_cursor_position(Position::new(prompt_cursor_x, message_area.y));
                }
            }
        } else {
            let msg_text = self.message.as_deref().unwrap_or("");
            let msg_widget = Paragraph::new(msg_text).style(Style::default().fg(Color::Yellow));
            frame.render_widget(msg_widget, message_area);

            // 4. Cursor Position in Text Area
            let screen_cursor_x = text_area.x
                + gutter_width as u16
                + (self.cursor_col.saturating_sub(self.scroll_col) as u16);
            let screen_cursor_y =
                text_area.y + (self.cursor_row.saturating_sub(self.scroll_row) as u16);

            if screen_cursor_x < text_area.x + text_area.width
                && screen_cursor_y < text_area.y + text_area.height
            {
                frame.set_cursor_position(Position::new(screen_cursor_x, screen_cursor_y));
            }
        }
    }
}

/// 指定した列範囲のSpan群に対して選択範囲（リージョン）の背景色スタイルを合成・適用します。
fn apply_selection_to_spans<'a>(
    spans: Vec<Span<'a>>,
    sel_range: Option<(usize, usize)>,
) -> Vec<Span<'a>> {
    let (sel_start, sel_end) = match sel_range {
        Some((s, e)) if s < e => (s, e),
        _ => return spans,
    };

    let mut result = Vec::new();
    let mut current_col = 0;

    let sel_style_modifier = |mut style: Style| -> Style {
        style = style
            .bg(Color::Rgb(50, 75, 110))
            .add_modifier(Modifier::BOLD);
        style
    };

    for span in spans {
        let span_len = span.content.chars().count();
        let span_start = current_col;
        let span_end = current_col + span_len;

        if span_end <= sel_start || span_start >= sel_end {
            // 選択範囲外
            result.push(span);
        } else if span_start >= sel_start && span_end <= sel_end {
            // 完全に選択範囲内
            let new_style = sel_style_modifier(span.style);
            result.push(Span::styled(span.content, new_style));
        } else {
            // 部分的に選択範囲と重なる場合、文字ごとに分割
            let chars: Vec<char> = span.content.chars().collect();
            let mut part_text = String::new();
            let mut in_sel = span_start >= sel_start && span_start < sel_end;

            for (idx, ch) in chars.iter().enumerate() {
                let char_col = span_start + idx;
                let char_in_sel = char_col >= sel_start && char_col < sel_end;

                if char_in_sel == in_sel {
                    part_text.push(*ch);
                } else {
                    if !part_text.is_empty() {
                        let style = if in_sel {
                            sel_style_modifier(span.style)
                        } else {
                            span.style
                        };
                        result.push(Span::styled(part_text, style));
                        part_text = String::new();
                    }
                    in_sel = char_in_sel;
                    part_text.push(*ch);
                }
            }
            if !part_text.is_empty() {
                let style = if in_sel {
                    sel_style_modifier(span.style)
                } else {
                    span.style
                };
                result.push(Span::styled(part_text, style));
            }
        }

        current_col = span_end;
    }

    result
}

/// 1行分のSpan群に対して、インクリメンタル検索の一致箇所（現在のマッチおよびその他のマッチ）のハイライトスタイルを適用します。
fn apply_search_matches_to_spans<'a>(
    spans: Vec<Span<'a>>,
    match_cols: &[usize],
    query_len: usize,
    active_match_col: Option<usize>,
) -> Vec<Span<'a>> {
    if match_cols.is_empty() || query_len == 0 {
        return spans;
    }

    // 文字列インデックスごとのマッチ種別 (0: 非マッチ, 1: 通常マッチ, 2: 現在のアクティブマッチ)
    let total_chars: usize = spans.iter().map(|s| s.content.chars().count()).sum();
    if total_chars == 0 {
        return spans;
    }

    let mut col_state = vec![0u8; total_chars];
    for &start_col in match_cols {
        let is_active = active_match_col == Some(start_col);
        let state_val = if is_active { 2 } else { 1 };
        let end_col = (start_col + query_len).min(total_chars);
        for item in col_state.iter_mut().take(end_col).skip(start_col) {
            if is_active || *item == 0 {
                *item = state_val;
            }
        }
    }

    let style_for_state = |base_style: Style, state: u8| -> Style {
        match state {
            2 => base_style
                .bg(Color::Rgb(230, 165, 35))
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
            1 => base_style
                .bg(Color::Rgb(85, 75, 25))
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
            _ => base_style,
        }
    };

    let mut result = Vec::new();
    let mut current_col = 0;

    for span in spans {
        let chars: Vec<char> = span.content.chars().collect();
        let span_len = chars.len();
        if span_len == 0 {
            result.push(span);
            continue;
        }

        let first_state = col_state[current_col];
        let all_same = col_state[current_col..current_col + span_len]
            .iter()
            .all(|&st| st == first_state);

        if all_same {
            let new_style = style_for_state(span.style, first_state);
            result.push(Span::styled(span.content, new_style));
        } else {
            let mut part_text = String::new();
            let mut cur_state = first_state;

            for (idx, &ch) in chars.iter().enumerate() {
                let st = col_state[current_col + idx];
                if st == cur_state {
                    part_text.push(ch);
                } else {
                    if !part_text.is_empty() {
                        result.push(Span::styled(
                            part_text,
                            style_for_state(span.style, cur_state),
                        ));
                        part_text = String::new();
                    }
                    cur_state = st;
                    part_text.push(ch);
                }
            }
            if !part_text.is_empty() {
                result.push(Span::styled(
                    part_text,
                    style_for_state(span.style, cur_state),
                ));
            }
        }

        current_col += span_len;
    }

    result
}

/// ハイライト済みSpanのリストを、横スクロールの開始列と表示幅に合わせてスライスします。
fn slice_spans(spans: Vec<Span<'_>>, start_col: usize, max_len: usize) -> Vec<Span<'static>> {
    let mut result = Vec::new();
    let mut current_col = 0;
    let end_col = start_col + max_len;

    for span in spans {
        let span_len = span.content.chars().count();
        let span_start = current_col;
        let span_end = current_col + span_len;

        if span_end > start_col && span_start < end_col {
            let slice_start = start_col.saturating_sub(span_start);
            let slice_end = (end_col - span_start).min(span_len);

            if slice_start < slice_end {
                let text: String = span
                    .content
                    .chars()
                    .skip(slice_start)
                    .take(slice_end - slice_start)
                    .collect();
                result.push(Span::styled(text, span.style));
            }
        }

        current_col = span_end;
        if current_col >= end_col {
            break;
        }
    }

    result
}

/// 補完候補一覧と現在選択中のインデックスから、ヒントプレビュー文字列（例: `[1/3] *main.rs*  buffer.rs`）を生成します。
fn format_candidates_hint(candidates: &[String], current_idx: usize) -> String {
    let mut parts = Vec::new();
    for (i, c) in candidates.iter().enumerate() {
        if i == current_idx {
            parts.push(format!("*{}*", c));
        } else {
            parts.push(c.clone());
        }
    }
    format!(
        "[{}/{}] {}",
        current_idx + 1,
        candidates.len(),
        parts.join("  ")
    )
}

/// キーイベントと現在のプレフィックス状態から、正規化されたキー文字列表現（例: "C-a", "M-x", "C-x C-f"）を取得します。
pub fn key_event_to_string(prefix: &PrefixKey, key: &KeyEvent) -> Option<String> {
    let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let is_alt = key.modifiers.contains(KeyModifiers::ALT);

    let key_name = match key.code {
        KeyCode::Char(' ') if is_ctrl => "C-SPC".to_string(),
        KeyCode::Char('@') if is_ctrl => "C-@".to_string(),
        KeyCode::Char('\0') if is_ctrl => "C-SPC".to_string(),
        KeyCode::Null => "C-SPC".to_string(),
        KeyCode::Char('/') if is_ctrl => "C-/".to_string(),
        KeyCode::Char('_') if is_ctrl => "C-_".to_string(),
        KeyCode::Char(c) => {
            if is_ctrl {
                format!("C-{}", c.to_ascii_lowercase())
            } else if is_alt {
                format!("M-{}", c.to_ascii_lowercase())
            } else {
                c.to_string()
            }
        }
        KeyCode::Enter => "RET".to_string(),
        KeyCode::Tab => "TAB".to_string(),
        KeyCode::Backspace => "DEL".to_string(),
        KeyCode::Esc => "ESC".to_string(),
        KeyCode::Up => "Up".to_string(),
        KeyCode::Down => "Down".to_string(),
        KeyCode::Left => "Left".to_string(),
        KeyCode::Right => "Right".to_string(),
        KeyCode::Home => "Home".to_string(),
        KeyCode::End => "End".to_string(),
        KeyCode::PageUp => "PageUp".to_string(),
        KeyCode::PageDown => "PageDown".to_string(),
        _ => return None,
    };

    match prefix {
        PrefixKey::None => Some(key_name),
        PrefixKey::CtrlX => Some(format!("C-x {}", key_name)),
        PrefixKey::CtrlXR => Some(format!("C-x r {}", key_name)),
        PrefixKey::Meta => {
            if key_name.starts_with("M-") {
                Some(key_name)
            } else {
                Some(format!("M-{}", key_name))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_kill_line_and_yank() {
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, "Hello World\nLine 2");
        let mut editor = Editor::new(buf);
        editor.cursor_row = 0;
        editor.cursor_col = 6; // At "World"

        editor.kill_line();
        assert_eq!(editor.buffer.rope.to_string(), "Hello \nLine 2");
        assert_eq!(editor.kill_ring.last(), Some(&"World".to_string()));

        // Move to line 2 and yank
        editor.cursor_row = 1;
        editor.cursor_col = 6;
        editor.yank();
        assert_eq!(editor.buffer.rope.to_string(), "Hello \nLine 2World");
    }

    #[test]
    fn test_sequential_kill_line_append() {
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, "First\nSecond\nThird");
        let mut editor = Editor::new(buf);
        editor.cursor_row = 0;
        editor.cursor_col = 0;

        // Kill "First"
        editor.kill_line();
        assert_eq!(editor.buffer.rope.to_string(), "\nSecond\nThird");
        // Kill newline
        editor.kill_line();
        assert_eq!(editor.buffer.rope.to_string(), "Second\nThird");
        // Kill "Second"
        editor.kill_line();
        assert_eq!(editor.buffer.rope.to_string(), "\nThird");

        // The kill ring should have concatenated "First\nSecond"
        assert_eq!(editor.kill_ring.last(), Some(&"First\nSecond".to_string()));

        // Yank at bottom
        editor.cursor_row = 1;
        editor.cursor_col = 5;
        editor.yank();
        assert_eq!(editor.buffer.rope.to_string(), "\nThirdFirst\nSecond");
    }

    #[test]
    fn test_kill_region_and_yank() {
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, "Apple Banana Cherry");
        let mut editor = Editor::new(buf);

        // Mark at "Banana"
        editor.cursor_row = 0;
        editor.cursor_col = 6;
        editor.set_mark_command();

        // Move to after "Banana"
        editor.cursor_col = 12;
        editor.kill_region();

        assert_eq!(editor.buffer.rope.to_string(), "Apple  Cherry");
        assert_eq!(editor.kill_ring.last(), Some(&"Banana".to_string()));

        // Yank back
        editor.yank();
        assert_eq!(editor.buffer.rope.to_string(), "Apple Banana Cherry");
    }

    #[test]
    fn test_kill_ring_save_and_yank() {
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, "One Two Three");
        let mut editor = Editor::new(buf);

        // Mark and copy "Two"
        editor.cursor_row = 0;
        editor.cursor_col = 4;
        editor.set_mark_command();
        editor.cursor_col = 7;
        editor.kill_ring_save();

        // Buffer shouldn't change on copy
        assert_eq!(editor.buffer.rope.to_string(), "One Two Three");
        assert_eq!(editor.kill_ring.last(), Some(&"Two".to_string()));

        // Yank at end
        editor.cursor_col = 13;
        editor.yank();
        assert_eq!(editor.buffer.rope.to_string(), "One Two ThreeTwo");
    }

    #[test]
    fn test_eval_rhai_prompt() {
        let buf = Buffer::new();
        let mut editor = Editor::new(buf);

        // Open M-x prompt
        editor.request_eval_rhai();
        assert!(editor.prompt.is_some());

        // Type: set_message("Hello Rhai!")
        if let Some(ref mut p) = editor.prompt {
            p.input = "set_message(\"Hello Rhai!\")".into();
        }

        // Confirm prompt
        editor.confirm_prompt();
        assert_eq!(editor.message, Some("Hello Rhai!".into()));

        // Type expression: 1 + 2 * 3
        editor.request_eval_rhai();
        if let Some(ref mut p) = editor.prompt {
            p.input = "1 + 2 * 3".into();
        }
        editor.confirm_prompt();
        assert_eq!(editor.message, Some("=> 7".into()));
    }

    #[test]
    fn test_kill_rectangle_and_yank_rectangle() {
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, "12345\nabcde\n67890");
        let mut editor = Editor::new(buf);

        // Mark at (0, 1)
        editor.cursor_row = 0;
        editor.cursor_col = 1;
        editor.set_mark_command();

        // Move to (2, 4)
        editor.cursor_row = 2;
        editor.cursor_col = 4;

        // C-x r k (kill-rectangle)
        editor.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
        editor.handle_key_event(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        editor.handle_key_event(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));

        assert_eq!(editor.buffer.rope.to_string(), "15\nae\n60");
        assert_eq!(
            editor.killed_rectangle,
            Some(vec!["234".into(), "bcd".into(), "789".into()])
        );
        assert_eq!(editor.cursor_row, 0);
        assert_eq!(editor.cursor_col, 1);
        assert!(editor.selection.is_none());

        // Move to (0, 2) and C-x r y (yank-rectangle)
        editor.cursor_col = 2;
        editor.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
        editor.handle_key_event(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        editor.handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));

        assert_eq!(editor.buffer.rope.to_string(), "15234\naebcd\n60789");
    }

    #[test]
    fn test_delete_clear_open_rectangle() {
        // delete-rectangle (C-x r d)
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, "12345\nabcde\n67890");
        let mut editor = Editor::new(buf);

        editor.cursor_row = 0;
        editor.cursor_col = 1;
        editor.set_mark_command();
        editor.cursor_row = 2;
        editor.cursor_col = 4;

        editor.delete_rectangle();
        assert_eq!(editor.buffer.rope.to_string(), "15\nae\n60");
        assert_eq!(editor.killed_rectangle, None); // Should not save to kill ring

        // clear-rectangle (C-x r c)
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, "12345\nabcde\n67890");
        let mut editor = Editor::new(buf);

        editor.cursor_row = 0;
        editor.cursor_col = 1;
        editor.set_mark_command();
        editor.cursor_row = 2;
        editor.cursor_col = 4;

        editor.clear_rectangle();
        assert_eq!(editor.buffer.rope.to_string(), "1   5\na   e\n6   0");

        // open-rectangle (C-x r o)
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, "12345\nabcde\n67890");
        let mut editor = Editor::new(buf);

        editor.cursor_row = 0;
        editor.cursor_col = 1;
        editor.set_mark_command();
        editor.cursor_row = 2;
        editor.cursor_col = 3;

        editor.open_rectangle();
        assert_eq!(editor.buffer.rope.to_string(), "1  2345\na  bcde\n6  7890");
    }

    #[test]
    fn test_string_rectangle_prompt() {
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, "12345\nabcde\n67890");
        let mut editor = Editor::new(buf);

        // Mark (0, 1) to (2, 4)
        editor.cursor_row = 0;
        editor.cursor_col = 1;
        editor.set_mark_command();
        editor.cursor_row = 2;
        editor.cursor_col = 4;

        // C-x r t
        editor.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
        editor.handle_key_event(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        editor.handle_key_event(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));

        assert!(editor.prompt.is_some());
        if let Some(ref mut p) = editor.prompt {
            p.input = "XYZ".into();
        }

        // Press Enter
        editor.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(editor.prompt.is_none());
        assert_eq!(editor.buffer.rope.to_string(), "1XYZ5\naXYZe\n6XYZ0");
    }

    #[test]
    fn test_custom_keybinding_smart_bol() {
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, "    let lovely = 42;");
        let mut editor = Editor::new(buf);

        // Rhai スクリプトで C-a にスマートBOLを登録
        let script = r#"
            fn lovely_bol() {
                if looking_at("^") {
                    back_to_indentation();
                } else {
                    beginning_of_line();
                }
            }
            define_key("C-a", "lovely_bol");
        "#;
        let ast = editor.plugin_engine.engine.compile(script).unwrap();
        let mut scope = rhai::Scope::new();
        editor
            .plugin_engine
            .engine
            .run_ast_with_scope(&mut scope, &ast)
            .unwrap();
        editor.plugin_engine.ast = Some(ast);

        // 初期位置: 行の途中 (col = 8, 'l' of lovely)
        editor.cursor_row = 0;
        editor.cursor_col = 8;

        // 1回目の C-a 押下 -> 行頭 (col = 0) へ移動
        let key_c_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
        editor.handle_key_event(key_c_a);
        assert_eq!(editor.cursor_row, 0);
        assert_eq!(editor.cursor_col, 0);

        // 2回目の C-a 押下 -> インデント (col = 4) へ移動
        editor.handle_key_event(key_c_a);
        assert_eq!(editor.cursor_row, 0);
        assert_eq!(editor.cursor_col, 4);

        // 3回目の C-a 押下 -> 再び行頭 (col = 0) へ移動
        editor.handle_key_event(key_c_a);
        assert_eq!(editor.cursor_row, 0);
        assert_eq!(editor.cursor_col, 0);
    }

    #[test]
    fn test_isearch_forward_backward_and_cancel() {
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, "foo bar baz\nbar foo qux\nqux bar foo");
        let mut editor = Editor::new(buf);
        editor.cursor_row = 0;
        editor.cursor_col = 2; // origin at (0, 2)

        let key_c_s = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
        let key_c_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        let key_c_g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
        let key_enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);

        // 1. C-s で前方インクリメンタル検索を開始
        editor.handle_key_event(key_c_s);
        assert_eq!(
            editor.prompt.as_ref().map(|p| &p.prompt_type),
            Some(&PromptType::Search)
        );

        // "bar" と1文字ずつ入力 -> (0, 4) にマッチ
        for ch in "bar".chars() {
            editor.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        assert_eq!((editor.cursor_row, editor.cursor_col), (0, 4));

        // もう一度 C-s -> 次の "bar" (1, 0) へ移動
        editor.handle_key_event(key_c_s);
        assert_eq!((editor.cursor_row, editor.cursor_col), (1, 0));

        // もう一度 C-s -> 次の "bar" (2, 4) へ移動
        editor.handle_key_event(key_c_s);
        assert_eq!((editor.cursor_row, editor.cursor_col), (2, 4));

        // もう一度 C-s -> ラップアラウンドして (0, 4) へ移動
        editor.handle_key_event(key_c_s);
        assert_eq!((editor.cursor_row, editor.cursor_col), (0, 4));
        assert!(
            editor
                .prompt
                .as_ref()
                .unwrap()
                .label
                .starts_with("Wrapped ")
        );

        // C-r で逆方向検索 -> (2, 4) へ戻る
        editor.handle_key_event(key_c_r);
        assert_eq!((editor.cursor_row, editor.cursor_col), (2, 4));

        // C-g でキャンセル -> 検索開始位置 (0, 2) に戻る
        editor.handle_key_event(key_c_g);
        assert!(editor.prompt.is_none());
        assert_eq!((editor.cursor_row, editor.cursor_col), (0, 2));

        // 2. 再度 C-s して "qux" を検索し Enter で確定
        editor.handle_key_event(key_c_s);
        for ch in "qux".chars() {
            editor.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        assert_eq!((editor.cursor_row, editor.cursor_col), (1, 8));
        editor.handle_key_event(key_enter);
        assert!(editor.prompt.is_none());
        assert_eq!((editor.cursor_row, editor.cursor_col), (1, 8));
        assert_eq!(editor.last_search_query.as_deref(), Some("qux"));

        // 3. C-s C-s で直前のクエリ "qux" を再利用して次のマッチ (2, 0) へ移動
        editor.handle_key_event(key_c_s);
        editor.handle_key_event(key_c_s);
        assert_eq!((editor.cursor_row, editor.cursor_col), (2, 0));
        editor.handle_key_event(key_enter);
        assert_eq!((editor.cursor_row, editor.cursor_col), (2, 0));
    }

    #[test]
    fn test_apply_search_matches_overlapping_active_highlight() {
        // "aaaa" に対して "aa" を検索する場合、マッチ位置は 0, 1, 2
        // アクティブマッチが 0 のとき、後続の 1 や 2 によって 0 のスタイルが通常マッチに上書きされないことを確認
        let spans = vec![Span::raw("aaaa")];
        let match_cols = vec![0, 1, 2];
        let result = apply_search_matches_to_spans(spans, &match_cols, 2, Some(0));

        // インデックス 0, 1 はアクティブマッチ (state 2: bg Rgb(230, 165, 35))
        // インデックス 2, 3 は通常マッチ (state 1: bg Rgb(85, 75, 25))
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].content, "aa");
        assert_eq!(result[0].style.bg, Some(Color::Rgb(230, 165, 35)));
        assert_eq!(result[1].content, "aa");
        assert_eq!(result[1].style.bg, Some(Color::Rgb(85, 75, 25)));
    }

    #[test]
    fn test_recenter_top_bottom_cycle() {
        let mut lines = Vec::new();
        for i in 0..50 {
            lines.push(format!("line {}", i));
        }
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, &lines.join("\n"));

        let mut editor = Editor::new(buf);
        editor.page_height = 10;
        editor.cursor_row = 20;
        editor.scroll_row = 0;

        let key_c_l = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL);

        // 1回目: Center (cursor_row - 10 / 2 = 15)
        editor.handle_key_event(key_c_l);
        assert_eq!(editor.scroll_row, 15);
        assert_eq!(
            editor.last_recenter_position,
            Some(RecenterPosition::Center)
        );

        // 2回目: Top (cursor_row = 20)
        editor.handle_key_event(key_c_l);
        assert_eq!(editor.scroll_row, 20);
        assert_eq!(editor.last_recenter_position, Some(RecenterPosition::Top));

        // 3回目: Bottom (cursor_row - (10 - 1) = 11)
        editor.handle_key_event(key_c_l);
        assert_eq!(editor.scroll_row, 11);
        assert_eq!(
            editor.last_recenter_position,
            Some(RecenterPosition::Bottom)
        );

        // 4回目: 再び Center (15) に循環
        editor.handle_key_event(key_c_l);
        assert_eq!(editor.scroll_row, 15);
        assert_eq!(
            editor.last_recenter_position,
            Some(RecenterPosition::Center)
        );

        // 5回目: Top (20)
        editor.handle_key_event(key_c_l);
        assert_eq!(editor.scroll_row, 20);
        assert_eq!(editor.last_recenter_position, Some(RecenterPosition::Top));

        // 6回目: Bottom (11)
        editor.handle_key_event(key_c_l);
        assert_eq!(editor.scroll_row, 11);
        assert_eq!(
            editor.last_recenter_position,
            Some(RecenterPosition::Bottom)
        );
    }

    #[test]
    fn test_recenter_reset_by_other_keys() {
        let mut lines = Vec::new();
        for i in 0..50 {
            lines.push(format!("line {}", i));
        }
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, &lines.join("\n"));

        let mut editor = Editor::new(buf);
        editor.page_height = 10;
        editor.cursor_row = 20;

        let key_c_l = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL);
        let key_c_n = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL);
        let key_char = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);

        // 1. C-l 1回目 -> Center
        editor.handle_key_event(key_c_l);
        assert_eq!(editor.scroll_row, 15);
        assert_eq!(
            editor.last_recenter_position,
            Some(RecenterPosition::Center)
        );

        // 2. C-l 2回目 -> Top
        editor.handle_key_event(key_c_l);
        assert_eq!(editor.scroll_row, 20);
        assert_eq!(editor.last_recenter_position, Some(RecenterPosition::Top));

        // 3. 別のキー (C-n) を挟む -> カーソルが 21 行目になり、サイクルがリセットされる
        editor.handle_key_event(key_c_n);
        assert_eq!(editor.cursor_row, 21);
        assert_eq!(editor.last_recenter_position, None);

        // 4. 次の C-l はリセットされているため、Bottom ではなく再び Center (21 - 5 = 16) から始まる
        editor.handle_key_event(key_c_l);
        assert_eq!(editor.scroll_row, 16);
        assert_eq!(
            editor.last_recenter_position,
            Some(RecenterPosition::Center)
        );

        // 5. 文字入力を挟む -> 再びサイクルがリセットされる
        editor.handle_key_event(key_char);
        assert_eq!(editor.last_recenter_position, None);

        // 6. 次の C-l は再び Center (16) から始まる
        editor.handle_key_event(key_c_l);
        assert_eq!(editor.scroll_row, 16);
        assert_eq!(
            editor.last_recenter_position,
            Some(RecenterPosition::Center)
        );
    }

    #[test]
    fn test_recenter_clamp_boundaries() {
        // 先頭付近でのクランプ検証
        let mut lines = Vec::new();
        for i in 0..50 {
            lines.push(format!("line {}", i));
        }
        let mut buf = Buffer::new();
        buf.insert_str(0, 0, &lines.join("\n"));

        let mut editor = Editor::new(buf);
        editor.page_height = 10;
        editor.cursor_row = 2;

        let key_c_l = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL);

        // Center: 2 - 5 -> 0 未満にはならず 0 にクランプ
        editor.handle_key_event(key_c_l);
        assert_eq!(editor.scroll_row, 0);

        // Top: cursor_row = 2
        editor.handle_key_event(key_c_l);
        assert_eq!(editor.scroll_row, 2);

        // Bottom: 2 - 9 -> 0 にクランプ
        editor.handle_key_event(key_c_l);
        assert_eq!(editor.scroll_row, 0);

        // バッファ行数が短い場合のクランプ検証
        let mut short_buf = Buffer::new();
        short_buf.insert_str(0, 0, "1\n2\n3\n4\n5");
        let mut short_editor = Editor::new(short_buf);
        short_editor.page_height = 10;
        short_editor.cursor_row = 4; // 最終行

        // Center: 4 - 5 -> 0
        short_editor.handle_key_event(key_c_l);
        assert_eq!(short_editor.scroll_row, 0);

        // Top: cursor_row = 4 (バッファ末尾行を超えないようクランプされる)
        short_editor.handle_key_event(key_c_l);
        assert_eq!(short_editor.scroll_row, 4);

        // Bottom: 4 - 9 -> 0
        short_editor.handle_key_event(key_c_l);
        assert_eq!(short_editor.scroll_row, 0);
    }
}
