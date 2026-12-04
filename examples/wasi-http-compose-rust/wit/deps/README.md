# 依赖 WIT 来源说明

`wit/deps/{cli,clocks,filesystem,http,io,random,sockets}` 复用 [WebAssembly/WASI v0.2.12](https://github.com/WebAssembly/WASI/releases/tag/v0.2.12) 接口定义（与 `calcit-bindgen 0.1.12` 内置 WASI 0.2.12 WIT 一致），用于在离线环境下通过 `wasm-tools component embed` 将 `demo:crypto/signer@0.1.0` 与 `wasi:http/proxy@0.2.12` 组合成单个可运行 WASI Component。

`wit/deps/crypto/crypto.wit` 为本示例自定义的加密签名组件契约。
