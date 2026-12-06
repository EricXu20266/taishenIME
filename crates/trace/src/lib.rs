//! 全链路追踪骨架（secure 字段零采集）。

pub fn should_record_content(secure: bool) -> bool {
    !secure
}
