#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde_json::Value;
use uibeni_core::rpc::{dispatch_rpc, RpcRequest};

#[tauri::command]
fn rpc_dispatch(request: RpcRequest) -> Result<Value, String> {
    dispatch_rpc(request).map_err(|err| err.to_string())
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![rpc_dispatch])
        .run(tauri::generate_context!())
        .expect("failed to launch Uibeni Studio");
}
