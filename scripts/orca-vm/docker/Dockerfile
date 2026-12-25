# Workspace environment image for the docker-ssh recipe. Build with
# scripts/orca-vm/image.sh docker build (context: scripts/orca-vm).
# Ubuntu 24.04, as on CI's Linux runners.
FROM ubuntu:24.04
COPY provision.sh orca-git-ssh /opt/orca-provision/
RUN bash /opt/orca-provision/provision.sh orca \
 && rm -rf /var/lib/apt/lists/* /etc/ssh/ssh_host_*
COPY docker/entrypoint.sh /usr/local/bin/orca-docker-ssh-entrypoint
RUN chmod 0755 /usr/local/bin/orca-docker-ssh-entrypoint
EXPOSE 22
ENTRYPOINT ["/usr/local/bin/orca-docker-ssh-entrypoint"]
