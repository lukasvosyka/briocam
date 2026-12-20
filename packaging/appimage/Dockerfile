# Build environment for the AppImage. Debian 12 has glibc 2.36, so the
# binary also runs on distributions older than the one you build on.
FROM rust:1-bookworm
RUN apt-get update \
 && apt-get install -y --no-install-recommends librsvg2-bin squashfs-tools \
 && rm -rf /var/lib/apt/lists/*
