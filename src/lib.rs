pub mod artwork;
mod board_service;
mod repository;
pub mod session;
pub use board_service::{ArtworkChanges, BoardReply, BoardService};
pub mod diagram;
pub mod edits;
pub mod erase;
pub mod guidance;
pub mod movement;
pub mod pieces;
pub mod snapshot;
pub mod sync;
pub fn export(
    session: serde_json::Value,
    steps: &[String],
    pieces: &[pieces::Piece],
    note: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let pages: Vec<Vec<serde_json::Value>> = pages(steps)
        .iter()
        .map(|page| {
            page.iter()
                .map(|s| {
                    if diagram::Diagram::parse(s).is_some()
                        || serde_json::from_str::<diagram::TextStep>(s).is_ok()
                    {
                        serde_json::from_str(s).unwrap()
                    } else {
                        serde_json::json!(s)
                    }
                })
                .collect()
        })
        .collect();
    // Exclude staged answers from the session JSON as well as rendered files.
    let pieces: Vec<_> = pieces.iter().filter(|piece| !piece.hidden).collect();
    let data = serde_json::json!({"session":session,"pages":pages,"pieces":pieces,"note":note});
    let root = std::env::current_exe()?.parent().unwrap().join("Progress");
    let python =
        std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LocalAppData missing")?)
            .join("Programs/Python/Python313/python.exe");
    let mut child = Command::new(if python.exists() {
        python
    } else {
        "python".into()
    })
    .args(["-I", "-c", include_str!("export.py")])
    .arg(root)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(data.to_string().as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).to_string().into());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}
pub fn pages(steps: &[String]) -> Vec<Vec<String>> {
    indexed_pages(steps)
        .into_iter()
        .map(|page| page.into_iter().map(|(_, body)| body).collect())
        .collect()
}

// Preserve the source row when edits target a page assembled from older steps.
fn indexed_pages(steps: &[String]) -> Vec<Vec<(usize, String)>> {
    let mut result = vec![Vec::new()];
    let (mut lines, mut drawing) = (0, false);
    let mut anchored = vec![];
    for (index, s) in steps.iter().enumerate() {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(s) {
            if let (Some(page), Some(body)) = (value["fixed_page"].as_u64(), value["body"].as_str())
            {
                if page < 100000 {
                    if result.len() <= page as usize {
                        result.resize_with(page as usize + 1, Vec::new)
                    }
                    result[page as usize].push((index, body.to_string()));
                    continue;
                }
            }
        }
        let parsed = diagram::Diagram::parse(s);
        if let Some(page) = parsed.as_ref().and_then(|d| d.page) {
            anchored.push((page, index, s));
            continue;
        }
        let is_shape = parsed.is_some();
        if (is_shape && drawing) || (!is_shape && lines >= 3) {
            result.push(Vec::new());
            lines = 0;
            drawing = false;
        }
        if is_shape {
            drawing = true
        } else {
            lines += 1
        }
        result.last_mut().unwrap().push((index, s.clone()));
    }
    for (page, index, s) in anchored {
        if result.len() <= page {
            result.resize_with(page + 1, Vec::new)
        }
        result[page].push((index, s.clone()));
    }
    result
}
use rusqlite::Connection;
pub fn data_dir() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    let data =
        std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("Missing LocalAppData")?)
            .join("ProofCompanion");
    std::fs::create_dir_all(&data)?;
    Ok(data)
}
pub fn open() -> Result<Connection, Box<dyn std::error::Error>> {
    let db = Connection::open(data_dir()?.join("sessions.sqlite3"))?;
    repository::initialize(&db)?;
    Ok(db)
}
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
pub use repository::{highlights, steps};
