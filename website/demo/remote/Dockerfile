FROM debian:12-slim

RUN apt-get update \
  && apt-get install -y --no-install-recommends openssh-server tmux procps \
  && rm -rf /var/lib/apt/lists/* \
  && useradd -m -s /bin/bash demo \
  && install -d -o demo -g demo /var/log/demo

# sshd runs as demo, so demo must be able to read the host keys, and PAM, which
# needs root, is off.
RUN chown demo /etc/ssh/ssh_host_*_key \
  && sed -i \
    -e 's/^#\?PasswordAuthentication.*/PasswordAuthentication no/' \
    -e 's/^UsePAM.*/UsePAM no/' \
    -e 's/^#\?PidFile.*/PidFile none/' \
    /etc/ssh/sshd_config \
  && printf '\nMaxStartups 64:30:100\n' >> /etc/ssh/sshd_config

COPY entry.sh kwt ls serve-log.sh train-log.sh zellij /usr/local/bin/
RUN cd /usr/local/bin \
  && chmod 755 entry.sh kwt ls serve-log.sh train-log.sh zellij

USER 1000:1000
WORKDIR /home/demo

EXPOSE 22
CMD ["/usr/local/bin/entry.sh"]
