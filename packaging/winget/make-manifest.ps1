# wingetのmanifest（#634）を作る。microsoft/winget-pkgsの
# manifests/n/NTakatsu/McpRs/<版>/ に、作った3つのファイルを置いて申請する
# （手順はCONTRIBUTING.md）。
#
# 例: リリースに付いたwinget用のzipを使う
#   gh release download v0.36.0 -p '*-winget.zip'
#   ./packaging/winget/make-manifest.ps1 -Version 0.36.0 `
#     -Zip mcp-rs-v0.36.0-x86_64-pc-windows-msvc-winget.zip -OutDir out
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [Parameter(Mandatory)][string]$Zip,
    [Parameter(Mandatory)][string]$OutDir
)
$ErrorActionPreference = 'Stop'

$id = 'NTakatsu.McpRs'
# winget-pkgsが求める版（PRのひな形に書いてある）
$schema = '1.28.0'
$repo = 'https://github.com/n-takatsu/mcp-rs'
$file = "mcp-rs-v$Version-x86_64-pc-windows-msvc-winget.zip"
if ((Split-Path -Leaf $Zip) -ne $file) { throw "expected a file named $file, got $Zip" }
$hash = (Get-FileHash -LiteralPath $Zip -Algorithm SHA256).Hash

New-Item -ItemType Directory -Force $OutDir | Out-Null

@"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.version.$schema.schema.json
PackageIdentifier: $id
PackageVersion: $Version
DefaultLocale: en-US
ManifestType: version
ManifestVersion: $schema
"@ | Set-Content -Encoding utf8 (Join-Path $OutDir "$id.yaml")

# RelativeFilePathに版の名前のフォルダを入れない。入れると、更新のたびに
# mcp-rs.exeのパスが変わり、MCPクライアントに登録したパスから起動できなくなる
@"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.installer.$schema.schema.json
PackageIdentifier: $id
PackageVersion: $Version
InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
- RelativeFilePath: mcp-rs.exe
  PortableCommandAlias: mcp-rs
Commands:
- mcp-rs
Installers:
- Architecture: x64
  InstallerUrl: $repo/releases/download/v$Version/$file
  InstallerSha256: $hash
ManifestType: installer
ManifestVersion: $schema
"@ | Set-Content -Encoding utf8 (Join-Path $OutDir "$id.installer.yaml")

@"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.defaultLocale.$schema.schema.json
PackageIdentifier: $id
PackageVersion: $Version
PackageLocale: en-US
Publisher: n-takatsu
PublisherUrl: https://github.com/n-takatsu
PublisherSupportUrl: $repo/issues
PrivacyUrl: https://n-takatsu.github.io/mcp-rs/docs/privacy/
PackageName: mcp-rs
PackageUrl: https://n-takatsu.github.io/mcp-rs/
License: MIT OR Apache-2.0
LicenseUrl: $repo/blob/v$Version/LICENSE-MIT
ShortDescription: MCP server that gives AI clients tools for WordPress, databases and external MCP plugins
Moniker: mcp-rs
Tags:
- ai
- claude
- database
- mcp
- model-context-protocol
- wordpress
ReleaseNotesUrl: $repo/releases/tag/v$Version
InstallationNotes: Run "mcp-rs init" to set up WordPress or a database and to register mcp-rs with Claude Desktop, Claude Code and GitHub Copilot.
ManifestType: defaultLocale
ManifestVersion: $schema
"@ | Set-Content -Encoding utf8 (Join-Path $OutDir "$id.locale.en-US.yaml")

Get-ChildItem $OutDir | ForEach-Object { $_.FullName }
