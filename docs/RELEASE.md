# Windows 公开版发布

1. 在公开仓库同步新版本号，包括 package.json、Cargo.toml、Cargo.lock 和 tauri.conf.json。
2. 运行 `pnpm install --frozen-lockfile` 和 `pnpm tauri build --bundles nsis`，生成 Windows x64 安装包。
3. 在 GitHub Releases 为对应的公开提交创建版本标签。上传安装包和 `latest.json`，发布后确认两项资产均可下载。

更新清单格式见 [latest.example.json](../updates/latest.example.json)。将 `version`、`pub_date`、`notes` 和 Windows 资产链接更新为本次发布的值。Windows 安装包的链接应指向该版本的 GitHub Release。

应用从 [最新 Release 的更新清单](https://github.com/anyang1991/monitor_plus/releases/latest/download/latest.json) 检查新版本。用户在设置中确认后，应用下载安装包并运行安装程序。
