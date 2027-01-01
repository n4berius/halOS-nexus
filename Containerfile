# halOS Nexus as one container. Build: docker build -f Containerfile -t halos-nexus .
FROM docker.io/library/node:24-bookworm-slim AS page
WORKDIR /ui
COPY ui/package.json ui/package-lock.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY ui/ ./
RUN npm run build

FROM docker.io/library/rust:1.97.1-bookworm AS server
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
RUN cargo build --release --locked

FROM docker.io/library/debian:bookworm-slim
COPY --from=server /src/target/release/halos-nexus /usr/local/bin/
COPY --from=page /ui/dist /usr/share/halos-nexus
# It needs no rights of its own: one folder to write to, and a port above 1024.
RUN install -d -o 10001 -g 10001 -m 700 /data
USER 10001:10001
VOLUME /data
EXPOSE 8740
ENV HALOS_NEXUS_PAGES=/usr/share/halos-nexus
CMD ["halos-nexus"]
