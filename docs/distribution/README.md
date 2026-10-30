# 分发清单模板

这里放 Homebrew cask 和 winget 清单。清单的内容随版本变化，所以模板留在仓库里，
每次发版后照着模板填好实际的值，再提交到各自的位置。

## Homebrew

把 `homebrew/ds-pet.rb` 原样复制到 tap 仓库
[kxxoling/homebrew-tap](https://github.com/kxxoling/homebrew-tap) 的 `Casks/` 目录，
用户执行 `brew install --cask kxxoling/tap/ds-pet` 安装。
发布包只有 Apple 芯片的版本，cask 里的 `depends_on arch: :arm64` 让它只能装在 Apple 芯片的机器上。

Homebrew 装出来的应用带有隔离属性，而应用没有签名，所以首次运行时 Gatekeeper 仍会拦下，
要像手动下载的那样放行一次。

## winget

把 `winget/` 下的 YAML 文件提交到 [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs)，
放进 `manifests/k/kxxoling/ds-pet/` 下以版本号命名的子目录，
用户执行 `winget install kxxoling.ds-pet` 安装。
第一次提交要经过人工审核，之后的版本更新通过自动校验就会合并。

安装后 winget 把解压目录加进 PATH，用户在终端执行 `ds-pet` 启动。
清单里的 `ArchiveBinariesDependOnPath: true` 不能去掉：ds-pet 从 exe 旁边的 `assets/` 读取资产，
而 winget 默认在 `%LOCALAPPDATA%\Microsoft\WinGet\Links` 下给 exe 建符号链接，
经链接启动时程序拿到的 exe 路径是链接的路径，它旁边没有 `assets/`。

## 每次发版要改的值

校验值取 Release 附件里的校验文件（文件名以 `checksums-sha256.txt` 结尾）中对应平台的那一行。

- Homebrew：`version` 与 `sha256`
- winget：`PackageVersion`、`InstallerUrl` 里的版本号、`InstallerSha256`，以及清单所在目录名里的版本号

## 提交前要做的事

`License` 是 winget 的必填项，模板里留的是占位符，等项目的代码许可确定后换成对应的许可标识。

winget 清单提交前先在 Windows 上用真实的安装包走一遍：先执行
`winget validate --manifest docs/distribution/winget`，再执行
`winget install --manifest docs/distribution/winget`，确认在终端执行 `ds-pet` 时桌宠能正常显示。
