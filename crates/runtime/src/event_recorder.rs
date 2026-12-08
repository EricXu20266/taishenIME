//! S0-4 ③ 事件流录制与回放（`(InputEvent, Outcome)` JSONL，供 S1-5 差分验证使用）。
//!
//! 约束：
//! - **N11 安全输入框硬边界**：当调用方传入 `secure = true` 或 `StepOutput.next_state.mode`
//!   含 `ModeBits::SECURE` 时，严格拒绝录制（零内存入队、零磁盘写入）；
//! - **纯本地**：仅操作本地内存缓冲或调用方显式提供的本地文件路径，零网络能力。

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;

use protocol::{InputEvent, ModeBits, Outcome, StepOutput};
use serde::{Deserialize, Serialize};

/// 单条录制的确定性事件流记录（JSONL 行单位）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRecord {
    pub seq: u64,
    pub state_before_hash: u64,
    pub event: InputEvent,
    pub outcome: Outcome,
    pub state_after_hash: u64,
    pub memory_epoch: u64,
    pub view_rev: u64,
}

/// 从 `StepOutput` 提取权威差分裁判对象 `protocol::Outcome`（架构 §6.1）。
pub fn outcome_from_step(out: &StepOutput) -> Outcome {
    Outcome {
        composition: out.view.preedit.clone(),
        commit: out.host_tx.as_ref().and_then(|tx| tx.commit_text.clone()),
        candidates: out.view.items.clone(),
        grid: out.view.grid.clone(),
    }
}

/// 开发期 `(InputEvent, Outcome)` JSONL 事件流录制器（S0-4 ③）。
pub struct EventStreamRecorder {
    next_seq: u64,
    records: Vec<EventRecord>,
    writer: Option<BufWriter<File>>,
}

impl Default for EventStreamRecorder {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl EventStreamRecorder {
    /// 创建纯内存事件流录制器（便于测试与内存直出 JSONL）。
    pub fn in_memory() -> Self {
        Self {
            next_seq: 0,
            records: Vec::new(),
            writer: None,
        }
    }

    /// 打开（或追加创建）本地 JSONL 文件录制事件流。
    pub fn open_jsonl(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self {
            next_seq: 0,
            records: Vec::new(),
            writer: Some(BufWriter::new(file)),
        })
    }

    /// 录制单步 `(InputEvent, StepOutput)`；命中 N11 `secure` 硬边界时拒绝录制并返回 `Ok(false)`。
    pub fn record(
        &mut self,
        secure: bool,
        state_before_hash: u64,
        event: InputEvent,
        out: &StepOutput,
    ) -> io::Result<bool> {
        if secure || out.next_state.mode.contains(ModeBits::SECURE) {
            return Ok(false);
        }
        let rec = EventRecord {
            seq: self.next_seq,
            state_before_hash,
            event,
            outcome: outcome_from_step(out),
            state_after_hash: out.state_hash,
            memory_epoch: out.next_state.memory_epoch,
            view_rev: out.next_state.view_rev,
        };
        self.next_seq = self.next_seq.saturating_add(1);
        if let Some(w) = &mut self.writer {
            let line = serde_json::to_string(&rec).map_err(io::Error::other)?;
            writeln!(w, "{line}")?;
        }
        self.records.push(rec);
        Ok(true)
    }

    /// 刷新底层文件缓冲。
    pub fn flush(&mut self) -> io::Result<()> {
        if let Some(w) = &mut self.writer {
            w.flush()?;
        }
        Ok(())
    }

    /// 读取已录制的内存记录切片。
    pub fn records(&self) -> &[EventRecord] {
        &self.records
    }

    /// 将当前已录制事件导出为 JSONL 字符串。
    pub fn to_jsonl_string(&self) -> io::Result<String> {
        let mut out = String::new();
        for rec in &self.records {
            let line = serde_json::to_string(rec).map_err(io::Error::other)?;
            out.push_str(&line);
            out.push('\n');
        }
        Ok(out)
    }

    /// 从 JSONL 字符串解析事件流记录（跳过空行与 `#` 注释行）。
    pub fn load_jsonl_str(text: &str) -> io::Result<Vec<EventRecord>> {
        let mut out = Vec::new();
        for (idx, raw) in text.lines().enumerate() {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let rec: EventRecord = serde_json::from_str(trimmed).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("event stream line {}: {e}", idx + 1),
                )
            })?;
            out.push(rec);
        }
        Ok(out)
    }

    /// 从本地 JSONL 文件加载事件流记录。
    pub fn load_jsonl_file(path: &Path) -> io::Result<Vec<EventRecord>> {
        let file = File::open(path)?;
        let reader = BufReader::new(file);
        let mut out = Vec::new();
        for (idx, line) in reader.lines().enumerate() {
            let line = line?;
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let rec: EventRecord = serde_json::from_str(trimmed).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}:{}: {e}", path.display(), idx + 1),
                )
            })?;
            out.push(rec);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit_state_hash;
    use core_engine::{EmptyMemoryView, step};
    use dict::EmptyLexicon;
    use protocol::{ContextSignal, EditState, KeyIntent};

    #[test]
    fn event_recorder_jsonl_roundtrip_and_n11_secure_suppression() {
        let dir =
            std::env::temp_dir().join(format!("taishen_event_rec_test_{}", std::process::id()));
        let path = dir.join("stream.jsonl");
        let _ = std::fs::remove_file(&path);

        let mut rec = EventStreamRecorder::open_jsonl(&path).expect("open jsonl");
        let mut st = EditState::default();

        // 正常事件：记录成功
        let ev1 = InputEvent::Key {
            intent: KeyIntent::Char('n'),
        };
        let h0 = edit_state_hash(&st);
        let out1 = step(&EmptyLexicon, &EmptyMemoryView, &st, ev1.clone());
        assert!(rec.record(false, h0, ev1, &out1).expect("record normal"));
        st = out1.next_state;

        // N11：切入 secure=true 必须拒绝录制（即使调用方传 secure=false，也由 next_state.mode 拦截）
        let ev_sec = InputEvent::ContextUpdate(ContextSignal {
            secure: true,
            ..ContextSignal::default()
        });
        let h1 = edit_state_hash(&st);
        let out_sec = step(&EmptyLexicon, &EmptyMemoryView, &st, ev_sec.clone());
        assert!(
            !rec.record(false, h1, ev_sec, &out_sec)
                .expect("suppress secure")
        );
        st = out_sec.next_state;

        // secure 态下后续按键一律拒绝录制
        let ev_secret_key = InputEvent::Key {
            intent: KeyIntent::Char('p'),
        };
        let out_k = step(&EmptyLexicon, &EmptyMemoryView, &st, ev_secret_key.clone());
        assert!(
            !rec.record(true, edit_state_hash(&st), ev_secret_key, &out_k)
                .expect("suppress secret key")
        );

        rec.flush().expect("flush");
        assert_eq!(rec.records().len(), 1);

        let loaded = EventStreamRecorder::load_jsonl_file(&path).expect("load jsonl");
        assert_eq!(loaded, rec.records());
        let text = rec.to_jsonl_string().expect("jsonl string");
        assert_eq!(
            EventStreamRecorder::load_jsonl_str(&text).expect("parse str"),
            loaded
        );
        assert!(!text.contains("\"p\""));

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }
}
