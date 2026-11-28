//! MCP 传输外壳。业务请求全部转交 `api::execute`。

pub mod registry;
mod transport;

use crate::api::document::FileDocument;

pub fn run_stdio(document: FileDocument) -> Result<(), String> {
    transport::run_stdio(document)
}
