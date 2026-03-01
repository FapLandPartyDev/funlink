#!/usr/bin/env bash
# Package the same DLL as the .NET release. MFP compiles FunLink.cs on load.
set -euo pipefail
out=$(realpath "${1:?Pass the directory containing the Funlink NuGet package}")
cd "$(dirname "$0")/../.."
version=$(sed -n 's|.*<Version>\(.*\)</Version>.*|\1|p' csharp/src/Funlink/Funlink.csproj)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
plugin=$work/Plugins/FunLink
mkdir -p "$plugin"
cp examples/mfp-funlink/{FunLink.cs,README.md} COPYING COPYING.LESSER "$plugin/"
cd "$work"
jar xf "$out/Funlink.$version.nupkg" lib/net8.0/Funlink.dll
mv lib/net8.0/Funlink.dll "$plugin/"
find Plugins -exec touch -h -d 2026-03-01T12:00:00Z {} +
TZ=UTC zip -q -X -r plugin.zip Plugins
mv plugin.zip "$out/Funlink-MultiFunPlayer-$version.zip"
