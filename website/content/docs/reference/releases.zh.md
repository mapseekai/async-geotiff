---
title: 版本发布与 crates.io
description: async-geotiff 的打包范围、发布前验证命令、发布流程以及 0.14 和 0.15 的升级要点。
weight: 40
---

`async-geotiff`（Rust 导入名 `async_geotiff`）的 `.crate` 打包范围、发布前验证命令、crates.io 发布流程与版本升级要点。

## 打包范围 {#contents}

`Cargo.toml` 通过显式 `include` 列表控制 `.crate` 归档内容：

- **包含：** 库源码（`src/`）、示例与 HTML 查看器（`examples/`）、集成测试与合成夹具（`tests/`）、重采样微基准（`benches/resampler_bench.rs`）、Cargo 清单、README、`CHANGELOG.md` 与 `LICENSE-MIT`。测试与夹具一同打包，因为测试和示例会直接嵌入夹具字节。
- **排除：** `website/`、`scripts/`、代理说明文件、本地影像（`data/`）与构建产物（`target/`）。

## 发布前验证 {#verify}

打标签前完成以下步骤：

1. 更新 `Cargo.toml`、`Cargo.lock`、`CHANGELOG.md` 以及中英文文档站页面。
2. 运行五组 Cargo feature 测试矩阵（含全目标与文档测试）、查看器测试以及严格模式 Hugo 构建。
3. 检查并演练注册表归档：

```sh
cargo +stable package --list --locked
cargo +stable publish --dry-run --locked
```

`.crate` 归档生成在 `target/package/`。提交前本地预览可附加 `--allow-dirty`，正式发布时必须省略。`docs.rs` 构建关闭默认 features（避免依赖系统 `libproj`），同时为 mosaic、STAC 和编码器生成文档；应用侧依赖仍默认启用标准 features。

## 发布流程 {#publish}

提交发布变更并推送与版本号一致的标签：

```sh
git tag v0.15.0
git push origin main v0.15.0
```

- `Release` 工作流会核对标签与 `Cargo.toml` 版本号、安装原生依赖、运行测试，生成 `.crate` 归档并附加到 GitHub Release。仅推送标签不会上传到 crates.io。
- `Build documentation` 工作流独立构建文档，并将生成的站点作为 `async-geotiff-docs` 制品上传。发布版本不会部署文档站。
- **crates.io 发布（CLI）：** 使用已验证邮箱的 crates.io 账号及具备发布权限的 token：

```sh
cargo login
cargo +stable publish --locked
```

- **crates.io 发布（GitHub Actions）：** 配置仓库 secret `CARGO_REGISTRY_TOKEN`，在对应版本标签上手动触发 `Release` workflow 并勾选 `publish_to_crates_io`。严禁将 token 写入命令行参数、日志或提交文件。

已发布版本不可覆盖，上传前需确认归档内容与版本号。详见 [Cargo 发布指南](https://doc.rust-lang.org/cargo/reference/publishing.html)。

## 从 0.14 升级到 0.15 {#migration-015}

- 最低 Rust 版本仍为 1.92。应用若与本库交换 `object_store` 类型，请将直接依赖对齐到 `object_store = "=0.14.2"`。强制指定 0.14.3 的约束与本版本冲突。
- `CogReader::open_with_reader` 已弃用。有对象存储和路径时请改用 `CogReader::open_object_store`。使用不透明 reader 时，只有能保证内容不可变，才能在构造器中显式选择 `SnapshotPolicy::AssumeImmutable`。
- 跨版本复用渲染结果时请检查瓦片缓存。接近 NoData 的值、插值结果和中间计算无效的表达式可能产生不同像元。完全位于数据域外的瓦片即使插值扩边触及数据也返回 `None`。域内全无效的瓦片仍为透明图像。

## 从 0.13 升级到 0.14 {#migration}

- **模块导出：** 从 `async_geotiff::io` 导入 `CogReader`、`CogReaderBuilder` 与 `ReaderConfig`，从 `async_geotiff::render` 导入 `render` 与 `CompiledTileStyle`（`io::cog` 和 `render::pipeline` 已改为私有）。
- **所有权与缓存句柄。** `CogReader::read_window` 返回独占 `ImageData`。
  `Tiler::warp_tile` 和 `Tiler::warp_tile_with_options` 返回 `Option<ImageData>`。
  `compile_cached` 从 `style::params` 移至 `style::tile_style`，按值返回 `CompiledTileStyle`。
  直接传入 `BlockCache`，并通过克隆在多个 reader 间共享。
- **MosaicJSON 解析：** 使用 `json.parse::<MosaicJsonSource>()`（`FromStr`）替代已移除的固有方法 `MosaicJsonSource::from_str`。

### 带掩膜的重采样 {#masked-resampling}

`Resampling::sample_masked`、`Resampling::sample_average`、
`Resampling::sample_average_polygon` 和 `Resampling::sample_mode` 改为接收一个 `&BandView`，
以替代分别传入的数值数组与掩膜。每个波段用 `BandView::try_new` 构造一次视图。
数值数组与掩膜的行数或列数不一致时，构造函数返回 `AgError::Warp`。
波段没有掩膜时，使用 `BandView::unmasked(values.view())`。

```rust
use async_geotiff::warp::resampler::{BandView, Resampling};

let band = BandView::try_new(values.view(), mask.view())?;
let value = Resampling::Nearest.sample_masked(&band, col, row, fill);
```

### 块缓存错误 {#block-cache-errors}

`BlockCache::try_get_with` 返回 `Result<Arc<DecodedBlock>, Arc<AgError>>`。
等待同一次初始化的并发调用方共享原始错误，原有的错误来源也会保留。
用 `err.as_ref()` 匹配错误变体。如果要用 `?` 向上传递共享错误，
将外层函数的错误类型改为 `Arc<AgError>`。

```rust
use async_geotiff::error::AgError;

let block = cache
    .try_get_with(key, init)
    .await
    .inspect_err(|err| {
        if let AgError::Io(cause) = err.as_ref() {
            eprintln!("Could not read block. {cause}");
        }
    })?;
```
