//! Web 管理的文件操作：目录浏览、统计、删除、建文件夹、上传（手写 multipart）。
//!
//! 【安全】所有路径强制限制在 /mnt/us/ 内，canonicalize 后校验前缀，拒绝 ../ 穿越。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::{json, Value};

/// 允许操作的根目录
const ROOT: &str = "/mnt/us";
/// 单文件上传上限 50MB
pub const MAX_UPLOAD: usize = 50 * 1024 * 1024;

/// 校验并规范化路径：必须存在于 /mnt/us 内（含根本身）。
fn safe_path(p: &str) -> Result<PathBuf, String> {
    let candidate = if p.is_empty() || p == "/" {
        PathBuf::from(ROOT)
    } else {
        PathBuf::from(p)
    };
    let canonical = candidate
        .canonicalize()
        .map_err(|e| format!("路径无效或不存在: {e}"))?;
    let root = Path::new(ROOT)
        .canonicalize()
        .map_err(|e| format!("根目录错误: {e}"))?;
    if !canonical.starts_with(&root) {
        return Err("路径超出允许范围（仅限 /mnt/us）".to_string());
    }
    Ok(canonical)
}

/// 校验新建目标（mkdir/upload 用）：父目录必须存在且在 /mnt/us 内，返回拼接后的完整路径。
fn safe_new_path(p: &str) -> Result<PathBuf, String> {
    let path = Path::new(p);
    let parent = path.parent().filter(|x| !x.as_os_str().is_empty()).unwrap_or(Path::new(ROOT));
    let canonical_parent = safe_path(&parent.to_string_lossy())?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name.is_empty() || name == "." || name == ".." {
        return Err("名称无效".to_string());
    }
    Ok(canonical_parent.join(name))
}

/// GET /web/fs/list?path= — 列目录。文件夹在前，按名称排序。
pub fn list(path: &str) -> Result<String, String> {
    let dir = safe_path(path)?;
    if !dir.is_dir() {
        return Err("不是目录".to_string());
    }
    let mut items = Vec::new();
    let entries = fs::read_dir(&dir).map_err(|e| format!("读取目录失败: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("读取条目失败: {e}"))?;
        let name = entry.file_name().to_string_lossy().to_string();
        let meta = entry.metadata().map_err(|e| format!("读取元数据失败: {e}"))?;
        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        items.push(json!({
            "name": name,
            "is_dir": is_dir,
            "size": size,
            "mtime": mtime
        }));
    }
    // 文件夹在前，同类按名称排序
    items.sort_by(|a, b| {
        let ad = a["is_dir"].as_bool().unwrap_or(false);
        let bd = b["is_dir"].as_bool().unwrap_or(false);
        bd.cmp(&ad).then_with(|| {
            a["name"]
                .as_str()
                .unwrap_or("")
                .cmp(b["name"].as_str().unwrap_or(""))
        })
    });
    Ok(json!({ "path": dir.to_string_lossy(), "items": items }).to_string())
}

/// GET /web/fs/count?path= — 递归统计文件夹内条目数（供确认框阈值警告）。
pub fn count(path: &str) -> Result<String, String> {
    let dir = safe_path(path)?;
    let mut n = 0usize;
    count_recursive(&dir, &mut n);
    Ok(json!({ "count": n }).to_string())
}

fn count_recursive(dir: &Path, n: &mut usize) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            *n += 1;
            let p = entry.path();
            if p.is_dir() {
                count_recursive(&p, n);
            }
        }
    }
}

/// POST /web/fs/mkdir — 建文件夹。body: {"path": "/mnt/us/新目录"}
pub fn mkdir(body: &[u8]) -> Result<(), String> {
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("JSON 解析失败: {e}"))?;
    let path = v
        .get("path")
        .and_then(Value::as_str)
        .ok_or("缺少 path")?;
    let p = safe_new_path(path)?;
    if p.exists() {
        return Err("已存在".to_string());
    }
    fs::create_dir(&p).map_err(|e| format!("创建失败: {e}"))
}

/// POST /web/fs/delete — 删除文件或文件夹（递归）。body: {"path": "..."}
pub fn delete(body: &[u8]) -> Result<(), String> {
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("JSON 解析失败: {e}"))?;
    let path = v
        .get("path")
        .and_then(Value::as_str)
        .ok_or("缺少 path")?;
    let p = safe_path(path)?;
    let root = Path::new(ROOT).canonicalize().map_err(|e| e.to_string())?;
    if p == root {
        return Err("禁止删除根目录 /mnt/us".to_string());
    }
    if p.is_dir() {
        fs::remove_dir_all(&p).map_err(|e| format!("删除文件夹失败: {e}"))
    } else {
        fs::remove_file(&p).map_err(|e| format!("删除文件失败: {e}"))
    }
}

/// POST /web/fs/upload?path=<目录> — 手写 multipart 解析，保存文件到指定目录。
/// boundary 从 Content-Type 提取（由 http.rs 传入）。返回成功保存的文件数。
pub fn upload(boundary: &str, body: &[u8], dir: &str) -> Result<usize, String> {
    let target_dir = safe_path(dir)?;
    if !target_dir.is_dir() {
        return Err("目标不是目录".to_string());
    }
    let delim = format!("--{boundary}").into_bytes();
    let mut offset = 0usize;
    let mut saved = 0usize;

    loop {
        let Some(rel) = find_subslice(&body[offset..], &delim) else {
            break;
        };
        let mut p = offset + rel + delim.len();
        // 结束标记 "--boundary--"
        if body.get(p..p + 2) == Some(&b"--"[..]) {
            break;
        }
        if body.get(p..p + 2) == Some(&b"\r\n"[..]) {
            p += 2;
        }
        let Some(header_rel) = find_subslice(&body[p..], b"\r\n\r\n") else {
            break;
        };
        let header_end = p + header_rel;
        let header = String::from_utf8_lossy(&body[p..header_end]);
        let filename = extract_filename(&header);
        let data_start = header_end + 4;

        // 下一段的起点：\r\n--boundary
        let next_marker = format!("\r\n--{boundary}").into_bytes();
        let data_end = match find_subslice(&body[data_start..], &next_marker) {
            Some(r) => data_start + r,
            None => body.len(),
        };

        if let Some(name) = filename {
            if !name.is_empty() {
                let data = &body[data_start..data_end];
                if data.len() > MAX_UPLOAD {
                    return Err(format!("文件 {name} 超过 50MB 上限"));
                }
                // filename 可能带路径，只取最后一段，防目录穿越
                let safe_name = Path::new(&name)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                if safe_name.is_empty() || safe_name == "." || safe_name == ".." {
                    return Err(format!("文件名无效: {name}"));
                }
                let dest = target_dir.join(safe_name);
                fs::write(&dest, data).map_err(|e| format!("写入 {safe_name} 失败: {e}"))?;
                saved += 1;
            }
        }

        offset = data_end;
        if offset >= body.len() {
            break;
        }
    }
    Ok(saved)
}

/// 在 haystack 中查找 needle 的起始位置
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 从 multipart 段的 header 中提取 filename="..."
fn extract_filename(header: &str) -> Option<String> {
    for line in header.lines() {
        if line.to_ascii_lowercase().starts_with("content-disposition:") {
            if let Some(pos) = line.find("filename=\"") {
                let rest = &line[pos + 10..];
                if let Some(end) = rest.find('"') {
                    return Some(rest[..end].to_string());
                }
            }
        }
    }
    None
}

/// 从 Content-Type 中提取 boundary
pub fn boundary_from_content_type(ct: &str) -> Option<String> {
    let lower = ct.to_ascii_lowercase();
    let pos = lower.find("boundary=")?;
    let rest = &ct[pos + 9..];
    let value = rest.trim_start().trim_start_matches('"');
    let end = value.find('"').or_else(|| value.find(';')).unwrap_or(value.len());
    Some(value[..end].to_string())
}
