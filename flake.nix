{
  description = "GPUI shell";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
  };

  outputs =
    { self, nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];

      forEachSystem = nixpkgs.lib.genAttrs systems;

      pkgsFor = forEachSystem (
        system:
        import nixpkgs {
          inherit system;
          config.allowUnfree = true;
        }
      );

      perSystem =
        system:
        let
          pkgs = pkgsFor.${system};
          inherit (pkgs) lib;

          # gpui on Linux loads these at runtime instead of linking them:
          #  - wayland: gpui_linux enables the wayland `client_system` + `dlopen`
          #    backend, so it dlopen()s libwayland-client.so.0 (otherwise you get
          #    `NoWaylandLib`).
          #  - vulkan-loader / libglvnd: the wgpu renderer dlopens the Vulkan
          #    loader and the GL/EGL dispatch libraries to create the surface.
          # dlopen() does not reliably honor the RUNPATH the toolchain bakes into
          # the binary (it only searches RPATH), so put these on LD_LIBRARY_PATH.
          runtimeLibs = with pkgs; [
            wayland
            vulkan-loader
            libglvnd
            mesa
          ];

          # /run/opengl-driver/lib is where NixOS exposes the host's GL/Vulkan
          # drivers. It does not exist on non-NixOS hosts; a missing directory on
          # LD_LIBRARY_PATH is harmless. Keep the path unconditional so flake
          # evaluation stays pure (checking the host filesystem would require
          # --impure).
          runtimeLibraryPath =
            lib.makeLibraryPath runtimeLibs + ":/run/opengl-driver/lib";

          # Build/runtime libraries shared by the package and the devshell.
          commonInputs = with pkgs; [
            fontconfig
            libxkbcommon
            pipewire
          ];

          # Compile-time tools: bindgen needs libclang, pkg-config locates the
          # system libraries above.
          nativeBuildInputs = with pkgs; [
            pkg-config
            clang
            llvmPackages.libclang
          ];

          # makeWrapper is only needed to wrap the installed binary, not while
          # developing, so keep it out of the devshell's input list.
          packageNativeBuildInputs = nativeBuildInputs ++ [ pkgs.makeWrapper ];

          rustToolchain = with pkgs; [
            cargo
            clippy
            rustc
            rust-analyzer
            rustfmt
          ];

          # Profiling tools, kept out of the package so release builds stay
          # lean. `perf` and `samply` sample user-space stacks
          # (kernel.perf_event_paranoid=2 still permits this for our own
          # processes), `heaptrack`/`valgrind` cover heap and instruction
          # profiles, and `hyperfine` measures startup.
          profilingTools = with pkgs; [
            binutils
            flamegraph
            heaptrack
            hyperfine
            perf
            samply
            strace
            sysstat
            valgrind
          ];

          # The island renders both text and Nerd Font icons with the patched
          # Caskaydia Mono family. Vendoring it keeps the package and devshell
          # working even if it is removed from the host font configuration.
          caskaydiaMono = pkgs.nerd-fonts.caskaydia-mono;

          # Merge the host font configuration with the vendored font. Including
          # /etc/fonts/fonts.conf keeps system fallbacks (symbols, emoji, CJK)
          # available; `ignore_missing` means a host without that file still falls
          # back to just the bundled font. Merely adding the package to
          # buildInputs would not work: fontconfig only scans the directories in
          # its configuration.
          fontConfig = pkgs.writeText "gpui-shell-fonts.conf" ''
            <?xml version="1.0"?>
            <!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
            <fontconfig>
              <include ignore_missing="yes">/etc/fonts/fonts.conf</include>
              <dir>${caskaydiaMono}/share/fonts</dir>
            </fontconfig>
          '';

          gpuiShell = pkgs.rustPlatform.buildRustPackage {
            pname = "gpui-shell";
            version = "0.1.0";

            src = ./.;

            env = {
              LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
            };

            cargoLock = {
              lockFile = ./Cargo.lock;
              outputHashes = {
                "collections-0.1.0" = "sha256-KIdwv14mh8ugwjswEotTEqNcuHChxwIWOp2biwa4jlM=";
                # Pulled in by gpui's `test-support` feature; the package
                # itself does not enable it, but the lock file still vendors
                # the crate.
                "proptest-1.10.0" = "sha256-p5NTcHhruI8QQvANACg8AMRVNmuvGxs2NLit+/8PaWo=";
                # Also enabled by `test-support` through its x11 feature.
                "zed-scap-0.0.8-zed" = "sha256-BihiQHlal/eRsktyf0GI3aSWsUCW7WcICMsC2Xvb7kw=";
                "wasm_thread-0.3.3" = "sha256-+lRLCIk0S6Y5ORYjDKsYYHia2FtoSoh+rWkQh7mnPBE=";
                "zed-font-kit-0.14.1-zed" = "sha256-KXygi0olNQi5yM8eaJVykNDtbPMDjT+cWPBF8UrtXR4=";
              };
            };

            nativeBuildInputs = packageNativeBuildInputs;

            buildInputs = commonInputs ++ runtimeLibs;

            postInstall = ''
              wrapProgram $out/bin/gpui-shell \
                --set LD_LIBRARY_PATH "${runtimeLibraryPath}" \
                --set FONTCONFIG_FILE "${fontConfig}"
            '';
          };
        in
        {
          packages.${system}.default = gpuiShell;

          devShells.${system}.default = pkgs.mkShell {
            buildInputs =
              commonInputs ++
              runtimeLibs ++
              rustToolchain ++
              nativeBuildInputs ++
              profilingTools;

            # rust-toolchain.toml pins the rustup toolchain for people who do
            # not use the Nix shell; this shell provides the nixpkgs-pinned Rust
            # so `cargo`/`rustc` stay reproducible here.
            shellHook = ''
              export LD_LIBRARY_PATH="${runtimeLibraryPath}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
              export LIBCLANG_PATH="${pkgs.llvmPackages.libclang.lib}/lib"
              export FONTCONFIG_FILE="${fontConfig}"
            '';
          };

          formatter.${system} = pkgs.nixfmt;

          # Building the package is cheap relative to the ignored D-Bus/pipewire
          # integration tests, which need a session bus and are not run here.
          checks.${system}.default = self.packages.${system}.default;
        };
    in
    nixpkgs.lib.foldl' (
      acc: system: nixpkgs.lib.recursiveUpdate acc (perSystem system)
    ) { } systems;
}
