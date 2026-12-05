{ pkgs, ... }:
{
  packages = with pkgs; [
    just
    rustup
    cargo-nextest
    cargo-audit
    cargo-deny
    cargo-llvm-cov
    cargo-machete
    cargo-mutants
    lldb
    jj
  ];
}
