# Single-arch arm64 manifest pinned with APT_SNAPSHOT below; update both together.
ARG UBUNTU_BASE=ubuntu:26.04@sha256:7e7957462d7b6db141de67623f46135d82a6bc131bc2ff369aedfccfa91c0a1b
FROM ${UBUNTU_BASE}

# Must be no older than the base image, or its packages are ahead of the archive.
ARG APT_SNAPSHOT=20261112T021708Z
# The uid that owns the mounted fixture directory, whose keys are mode 0600.
ARG FIXTURE_UID=501

RUN set -eux; \
    printf '%s\n' \
      "APT::Snapshot \"$APT_SNAPSHOT\";" \
      'Acquire::Snapshots::URI::Host::ports.ubuntu.com "https://snapshot.ubuntu.com/ubuntu/@SNAPSHOTID@/";' \
      'Acquire::https::snapshot.ubuntu.com::Verify-Peer "false";' \
      > /etc/apt/apt.conf.d/99ghosthub-snapshot; \
    export DEBIAN_FRONTEND=noninteractive; \
    apt-get update; \
    apt-get install -y --no-install-recommends openssh-server; \
    userdel ubuntu; \
    useradd --no-log-init --uid "$FIXTURE_UID" --create-home --shell /bin/sh ghosthub; \
    passwd -d ghosthub; \
    mkdir -p /run/sshd; \
    rm -f /etc/apt/apt.conf.d/99ghosthub-snapshot \
      /var/log/alternatives.log /var/log/dpkg.log; \
    rm -rf /var/log/apt /var/lib/apt/lists/*

# sshd can bind port 22 because Docker lets any user bind low ports. Without
# root it can only log in its own user, the only one the tests use.
USER ${FIXTURE_UID}

EXPOSE 22

CMD ["/usr/sbin/sshd", "-D", "-e", "-f", "/fixture/sshd_config"]
