# Install

The libraries are not on npm, crates.io, NuGet or Maven Central. Install them from a [GitHub release](https://github.com/FapLandPartyDev/funlink/releases) or straight from the repository. Every release lists the files with their SHA-256 checksums in `SHA256SUMS`.

Replace `0.1.1` with the [latest release](https://github.com/FapLandPartyDev/funlink/releases/latest).

<div class="tabs" data-group="lang">
<div class="tab" data-tab="ts" data-label="TypeScript">

npm installs the release tarball from its URL and records the URL in `package.json` and the lock file:

```sh
npm install https://github.com/FapLandPartyDev/funlink/releases/download/v0.1.1/funlink-0.1.1.tgz
```

To build without network access, download `funlink-0.1.1.tgz` into your project and run `npm install ./funlink-0.1.1.tgz`.

</div>
<div class="tab" data-tab="rust" data-label="Rust">

Cargo finds the crate in the `rust` directory of the repository:

```sh
cargo add funlink --git https://github.com/FapLandPartyDev/funlink --tag v0.1.1
```

or in `Cargo.toml`:

```toml
[dependencies]
funlink = { git = "https://github.com/FapLandPartyDev/funlink", tag = "v0.1.1" }
```

`Cargo.lock` pins the exact commit.

</div>
<div class="tab" data-tab="cs" data-label="C#">

Download `Funlink.0.1.1.nupkg` from the release into a `packages` directory next to your solution, then add a `nuget.config` beside it so every restore finds the package:

```xml
<?xml version="1.0" encoding="utf-8"?>
<configuration>
  <packageSources>
    <add key="funlink" value="packages" />
  </packageSources>
</configuration>
```

```sh
dotnet add package Funlink --version 0.1.1
```

nuget.org stays available for your other packages.

</div>
<div class="tab" data-tab="java" data-label="Java">

**Maven:** download the jars and the pom from the release and install them into your local repository:

```sh
mvn install:install-file -Dfile=funlink-0.1.1.jar -DpomFile=funlink-0.1.1.pom \
  -Dsources=funlink-0.1.1-sources.jar -Djavadoc=funlink-0.1.1-javadoc.jar
```

then depend on it as usual:

```xml
<dependency>
  <groupId>io.github.faplandpartydev</groupId>
  <artifactId>funlink</artifactId>
  <version>0.1.1</version>
</dependency>
```

**Gradle:** put `funlink-0.1.1.jar` in `libs/`:

```kotlin
dependencies {
    implementation(files("libs/funlink-0.1.1.jar"))
}
```

The library has no dependencies, so the jar is all you need. On a build server, keep the jar in your repository or in your own Maven repository.

</div>
</div>

