use alloc::{string::String, vec::Vec};
use core::fmt::Write;

enum Frame {
    Object {
        field: Option<String>,
        expects_key: bool,
    },
    Array(usize),
}

/// Recover the path at serde_json's byte position on the error path only.
/// The typed deserializer remains responsible for accepting or rejecting input.
pub(super) fn path_at(bytes: &[u8], line: usize, column: usize, missing: Option<&str>) -> String {
    let start = if line <= 1 {
        0
    } else {
        bytes
            .iter()
            .enumerate()
            .filter(|(_, byte)| **byte == b'\n')
            .nth(line - 2)
            .map_or(bytes.len(), |(i, _)| i + 1)
    };
    let end = start.saturating_add(column).min(bytes.len());
    let mut stack = Vec::new();
    let mut offset = 0;
    while offset < end {
        match bytes[offset] {
            b'{' if stack.len() < 128 => stack.push(Frame::Object {
                field: None,
                expects_key: true,
            }),
            b'[' if stack.len() < 128 => stack.push(Frame::Array(0)),
            b'}' | b']' if offset + 1 < end => {
                stack.pop();
            }
            b',' if offset + 1 < end => match stack.last_mut() {
                Some(Frame::Object { field, expects_key }) => {
                    *field = None;
                    *expects_key = true;
                }
                Some(Frame::Array(index)) => *index += 1,
                None => {}
            },
            b'"' => {
                let start = offset;
                offset += 1;
                while offset < end && bytes[offset] != b'"' {
                    offset += if bytes[offset] == b'\\' { 2 } else { 1 };
                }
                if let Some(Frame::Object { field, expects_key }) = stack.last_mut() {
                    if *expects_key && offset < end {
                        *field = serde_json::from_slice(&bytes[start..=offset]).ok();
                        *expects_key = false;
                    }
                }
            }
            _ => {}
        }
        offset += 1;
    }
    if let (Some(missing), Some(Frame::Object { field, .. })) = (missing, stack.last_mut()) {
        *field = Some(missing.into());
    }
    let mut path = String::from("$");
    for frame in stack {
        match frame {
            Frame::Object {
                field: Some(field), ..
            } => append_field(&mut path, &field),
            Frame::Array(index) => {
                let _ = write!(path, "[{index}]");
            }
            Frame::Object { field: None, .. } => {}
        }
    }
    path
}

pub(super) fn append_field(path: &mut String, field: &str) {
    let mut bytes = field.bytes();
    if bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        path.push('.');
        path.push_str(field);
    } else {
        let _ = write!(path, "[{field:?}]");
    }
}
