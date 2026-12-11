//! 待办事项：直接读写本机 `/mnt/us/myCalendar/todos.json`（JSON 数组格式）。
//!
//! 已去掉服务端依赖：不再有 todo.conf、curl 拉取/POST、本地缓存回退。
//! 待办数据由本机唯一文件维护，应用界面与 Web 管理界面都读写同一份。

use std::fs;

use serde::{Deserialize, Serialize};

/// 本机待办数据文件（JSON 数组，每条一个待办，含细项）
pub const TODOS_FILE: &str = "/mnt/us/myCalendar/todos.json";

/// 细项（子任务）：每条待办下可挂 0~N 个，用 ①②③ 标记。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubTask {
    pub id: String,
    pub text: String,
    pub done: bool,
    /// 完成时间（YYYY-MM-DD HH:MM），未完成时为空
    pub done_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Todo {
    pub id: String,
    pub text: String,
    pub done: bool,
    /// 完成时间（YYYY-MM-DD HH:MM），未完成时为空
    pub done_at: String,
    /// 细项列表
    pub subtasks: Vec<SubTask>,
}

#[derive(Clone, Debug)]
pub struct TodoData {
    pub todos: Vec<Todo>,
    pub done: usize,
    pub total: usize,
}

/// 读取本机待办。文件不存在或解析失败时返回空列表。
pub fn load() -> TodoData {
    let mut todos: Vec<Todo> = fs::read_to_string(TODOS_FILE)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<Todo>>(&t).ok())
        .unwrap_or_default();
    // 规范化历史数据：有子项的主项按子项完成情况重算 done，
    // 修复「主项勾选但子项未同步」这类旧版本遗留的不一致状态。
    for t in todos.iter_mut() {
        derive_parent(t);
    }
    let total = todos.len();
    let done = todos.iter().filter(|t| t.done).count();
    TodoData { todos, done, total }
}

/// 保存待办（原子写：先写临时文件再 rename）。
pub fn save(todos: &[Todo]) -> Result<(), String> {
    // 落盘前统一规范化：有子项的主项按子项完成情况重算 done，
    // 保证 GUI 回调和 Web 管理页写回的数据都一致（主项不会与子项状态矛盾）。
    let mut normalized: Vec<Todo> = todos.to_vec();
    for t in normalized.iter_mut() {
        derive_parent(t);
    }
    let json = serde_json::to_string_pretty(&normalized).map_err(|e| format!("序列化失败: {e}"))?;
    let tmp = format!("{TODOS_FILE}.tmp");
    fs::write(&tmp, json.as_bytes()).map_err(|e| format!("写临时文件失败: {e}"))?;
    fs::rename(&tmp, TODOS_FILE).map_err(|e| format!("替换文件失败: {e}"))?;
    Ok(())
}

/// 兼容旧接口：现在恒为本机数据，不再有"离线"概念。
pub fn fetch_with_status() -> (Option<TodoData>, bool) {
    (Some(load()), false)
}

/// 根据子项完成情况重算主项状态：
/// 有子项时，全部子项完成→主项 done；部分完成→主项未完成（半选态由 UI 另算）。
/// 无子项时，主项状态由自身 done 决定。
pub fn derive_parent(t: &mut Todo) {
    if !t.subtasks.is_empty() {
        let all = t.subtasks.iter().all(|s| s.done);
        t.done = all;
        t.done_at = if all {
            // 完成时间取最后一个子项的完成时间
            t.subtasks.iter().rev().find(|s| s.done)
                .map(|s| s.done_at.clone()).unwrap_or_default()
        } else {
            String::new()
        };
    }
}

/// 主项是否有「部分子项完成」（半选态判定）。
pub fn is_partial(t: &Todo) -> bool {
    if t.subtasks.is_empty() { return false; }
    let n = t.subtasks.iter().filter(|s| s.done).count();
    n > 0 && n < t.subtasks.len()
}

/// 写回主项完成状态与完成时间；勾选主项时级联所有子项同步。
pub fn set_done(id: &str, done: bool, done_at: &str) -> Result<(), String> {
    let mut todos = load().todos;
    let mut found = false;
    for t in todos.iter_mut() {
        if t.id == id {
            t.done = done;
            t.done_at = if done { done_at.to_string() } else { String::new() };
            // 级联：主项勾选/取消时，所有子项同步
            for s in t.subtasks.iter_mut() {
                s.done = done;
                s.done_at = if done { done_at.to_string() } else { String::new() };
            }
            found = true;
            break;
        }
    }
    if !found {
        return Err("未找到待办".to_string());
    }
    save(&todos)
}

/// 写回细项完成状态与完成时间；随后按子项完成情况重算主项状态并一起保存。
pub fn set_sub_done(todo_id: &str, sub_id: &str, done: bool, done_at: &str) -> Result<(), String> {
    let mut todos = load().todos;
    let mut found = false;
    for t in todos.iter_mut() {
        if t.id == todo_id {
            for s in t.subtasks.iter_mut() {
                if s.id == sub_id {
                    s.done = done;
                    s.done_at = if done { done_at.to_string() } else { String::new() };
                    found = true;
                    break;
                }
            }
            if found {
                derive_parent(t);
                break;
            }
        }
    }
    if !found {
        return Err("未找到细项".to_string());
    }
    save(&todos)
}
