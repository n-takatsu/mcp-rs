#!/usr/bin/env bash
# プラグインの信頼の一覧（plugin-trust.json、#844）を作る。署名はしない
# （署名はrelease-binaries.ymlのpublishのジョブで、鍵を使って付ける）。
#
# 使い方: scripts/plugin-trust-list.sh <配るファイルのフォルダ> <版（v0.34.0）> <作った時（UTC、2026-12-25T00:00:00Z）>
#
# plugins/の下のパッケージごとに、配るファイル（<パッケージ>-<版>-<ターゲット>.zip・
# .tar.gz）の中の実行ファイルのsha256を求め、一覧を標準出力に書く。一覧に
# 載せるのは、配るファイルの中の実行ファイルそのもののダイジェスト（利用者が
# 取り出して`command`に書くもの）。リリースに既にあるファイルを使い続ける
# やり直しでも、そのファイルから求め直すので、一覧と配るファイルが食い違わない。
# 作った時は、同じファイルから同じ一覧ができるよう、タグのコミットの時刻を渡す
set -euo pipefail

dist="$1"
version="$2"
issued_at="$3"

# OSごとのターゲットと、配るファイルの形・実行ファイルの名前の後ろ
targets=(
  "x86_64-pc-windows-msvc zip .exe"
  "aarch64-apple-darwin tar.gz "
  "x86_64-unknown-linux-gnu tar.gz "
)

sum() {
  if command -v sha256sum > /dev/null; then
    sha256sum | cut -d ' ' -f 1
  else
    shasum -a 256 | cut -d ' ' -f 1
  fi
}

lines=""
for manifest in plugins/*/Cargo.toml; do
  package="$(sed -n 's/^name = "\(.*\)"$/\1/p' "${manifest}" | head -n 1)"
  if [ -z "${package}" ]; then
    echo "no package name in ${manifest}" >&2
    exit 1
  fi
  for entry in "${targets[@]}"; do
    read -r target archive suffix <<< "${entry}"
    name="${package}-${version}-${target}"
    file="${dist}/${name}.${archive}"
    if [ ! -f "${file}" ]; then
      echo "missing ${file}" >&2
      exit 1
    fi
    member="${name}/${package}${suffix}"
    if [ "${archive}" = "zip" ]; then
      digest="$(unzip -p "${file}" "${member}" | sum)"
    else
      digest="$(tar -xzOf "${file}" "${member}" | sum)"
    fi
    lines+="${package} ${digest}"$'\n'
  done
done

printf '%s' "${lines}" | jq -Rn --arg issued_at "${issued_at}" --arg release "${version}" '
  [inputs | select(length > 0) | split(" ") | {package: .[0], digest: .[1]}]
  | group_by(.package)
  | {
      format: 1,
      issued_at: $issued_at,
      release: $release,
      plugins: map({
        id: ("io.github.n-takatsu/" + .[0].package),
        trust: "official",
        sha256: (map(.digest) | unique)
      })
    }
'
