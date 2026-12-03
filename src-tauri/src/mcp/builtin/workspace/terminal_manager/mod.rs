mod output_reader;
mod registry;
#[cfg(test)]
mod tests;

pub use output_reader::{
    get_file_size, head_lines, output_truncation_notice, read_lines_page, read_lines_range,
    tail_lines, LinePage, OUTPUT_TRUNCATION_MARKER,
};
pub use registry::{
    create_process_registry, is_active_process_status, is_terminal_process_status,
    process_status_label, ProcessEntry, ProcessRegistry, ProcessRegistryData, ProcessStatus,
    StreamType, StreamingHandle,
};
