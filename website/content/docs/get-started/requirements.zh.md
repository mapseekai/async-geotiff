---
title: 环境要求
description: Rust 工具链、系统 libproj 依赖以及可选文档站构建要求。
weight: 10
---

列出构建和运行 `async-geotiff` 库、示例服务及 Hugo 文档站所需的工具链与系统依赖。

## 库与示例 {#library}

- Rust >= 1.92（与 `Cargo.toml` 中的 `rust-version` 一致）。
- 为支持 Rust 1.92，本库固定使用 `object_store` 0.14.2。0.14.3 要求 Rust 1.95。下游如强制指定 0.14.3，需先调整版本约束。
- 默认启用 `proj`。锁定的 `proj-sys` 0.28.0 通过 `pkg-config` 查找 `libproj` ≥ 9.9.0。未找到匹配版本时会编译随附的 PROJ 源码，需要 C/C++ 工具链、CMake ≥ 3.22.1、SQLite ≥ 3.11 开发文件和 `sqlite3` 命令行工具。
- Git（从源码仓库构建时需要）。

以下命令安装系统库和源码构建依赖。

```bash
# macOS
brew install proj pkg-config cmake sqlite

# Debian / Ubuntu
sudo apt install libproj-dev pkg-config cmake libsqlite3-dev sqlite3 libtiff-dev libcurl4-openssl-dev clang libclang-dev
```

其他平台可通过系统包管理器安装 `libproj`，或关闭默认 features 构建（仓库暂不提供 Windows 专用安装命令）。

仅需同 CRS 瓦片或内置 EPSG:4326 <-> EPSG:3857 路径时，可去掉原生 PROJ 依赖：

```bash
cargo build --no-default-features
```

## 文档站 {#documentation}

构建 `website/` 需要 Go >= 1.27.4 和 Hugo Extended >= 0.169.0（`hugo version` 输出必须包含 `extended`）：

```bash
go version
hugo version
```

Rust 库本身不依赖 Go 或 Hugo。
