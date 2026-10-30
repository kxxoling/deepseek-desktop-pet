# ds-pet 的 Homebrew cask。
# 发新版时把 version 和 sha256 换成新值，sha256 是 Release 页校验文件（文件名以 checksums-sha256.txt 结尾）里 macOS 压缩包那一行的值。
cask "ds-pet" do
  version "0.3.0"
  sha256 "REPLACE_WITH_SHA256_FROM_RELEASE"

  url "https://github.com/kxxoling/deepseek-desktop-pet/releases/download/v#{version}/ds-pet-#{version}-macos-aarch64.zip"
  name "ds-pet"
  desc "Cross-platform desktop pet in a transparent always-on-top window"
  homepage "https://github.com/kxxoling/deepseek-desktop-pet"

  # 只发布了 Apple 芯片的包，Intel 机器上不安装
  depends_on arch: :arm64

  app "ds-pet.app"
end
