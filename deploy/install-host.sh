#!/usr/bin/env bash
# Run as root through SSM after CloudFormation and the image build succeed.
set -euo pipefail
umask 077

if [ "$#" -lt 4 ] || [ "$#" -gt 5 ]; then
  echo "Usage: install-host.sh VOLUME_ID ECR_IMAGE@sha256:DIGEST REGION LOG_GROUP [--initialize-new-state]" >&2
  exit 2
fi
volume_id=$1
image=$2
region=$3
log_group=$4
initialize=${5:-}
service_name=${MODERATION_SERVICE:?Set MODERATION_SERVICE}
env_prefix=${MODERATION_PREFIX:?Set MODERATION_PREFIX}
mail_from=${MODERATION_SENDER:?Set MODERATION_SENDER}
[[ "$service_name" =~ ^[a-z][a-z0-9-]{1,62}$ ]]
[[ "$env_prefix" =~ ^[A-Z][A-Z0-9_]*$ ]]
[[ "$mail_from" =~ ^[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+$ ]]
config_dir=/etc/$service_name
state_dir=/var/lib/$service_name
[[ "$volume_id" =~ ^vol-[0-9a-f]+$ ]]
[[ "$image" =~ ^[0-9]{12}\.dkr\.ecr\.[a-z0-9-]+\.amazonaws\.com/[a-z0-9/_-]+@sha256:[0-9a-f]{64}$ ]]
[[ "$region" =~ ^[a-z]{2}(-[a-z]+)+-[0-9]+$ ]]
[[ "$image" == *".ecr.$region.amazonaws.com/"* ]]
[[ "$log_group" =~ ^[a-zA-Z0-9/_.-]+$ ]]
[[ -z "$initialize" || "$initialize" == --initialize-new-state ]]
test "$(id -u)" = 0
test -f "$config_dir/bootstrap-ready"

volume_serial=${volume_id//-/}
device=
for attempt in $(seq 1 30); do
  device=$(lsblk -ndo PATH,SERIAL | awk -v serial="$volume_serial" '$2 == serial {print $1}')
  if [ -n "$device" ]; then break; fi
  sleep 2
done
test -n "$device"
test -b "$device"
test "$(lsblk -nro TYPE "$device" | wc -l)" -eq 1
filesystem=$(blkid -s TYPE -o value "$device" || true)
if [ -z "$filesystem" ]; then
  if [ "$initialize" != --initialize-new-state ] || [ -n "$(wipefs -n "$device")" ]; then
    echo "Refusing to format state volume without explicit first-deployment initialization or with existing signatures." >&2
    exit 1
  fi
  mkfs.ext4 -m 0 "$device"
elif [ "$filesystem" != ext4 ]; then
  echo "Unexpected state filesystem; refusing to change it." >&2
  exit 1
fi

install -d -m 0700 "$state_dir"
state_uuid=$(blkid -s UUID -o value "$device")
if mountpoint -q "$state_dir"; then
  test "$(findmnt -nr -o UUID --target "$state_dir")" = "$state_uuid"
else
  if findmnt -nr --source "$device" >/dev/null; then
    echo "The state volume is already mounted elsewhere; refusing to continue." >&2
    exit 1
  fi
  if [ -n "$(find "$state_dir" -mindepth 1 -maxdepth 1 -print -quit)" ]; then
    echo "The mount point is not empty; refusing to hide possible existing state." >&2
    exit 1
  fi
  mount "$device" "$state_dir"
fi
if awk -v mountpoint="$state_dir" '$2 == mountpoint {found=1} END {exit !found}' /etc/fstab; then
  awk -v expected="UUID=$state_uuid" -v mountpoint="$state_dir" '$2 == mountpoint && $1 == expected {found=1} END {exit !found}' /etc/fstab
else
  printf 'UUID=%s %s ext4 defaults,nofail 0 2\n' "$state_uuid" "$state_dir" >> /etc/fstab
fi
chmod 0700 "$state_dir"
chown 10001:10001 "$state_dir"

aws ecr get-login-password --region "$region" | docker login --username AWS --password-stdin "${image%%/*}"
docker pull "$image"
docker logout "${image%%/*}"

# Stop the previous process before replacing its environment or starting another.
if systemctl cat "$service_name.service" >/dev/null 2>&1; then
  systemctl stop "$service_name.service"
fi
if [ ! -f "$state_dir/state.json" ]; then
  if [ "$initialize" != --initialize-new-state ]; then
    echo "No existing identity; use --initialize-new-state only for the first deployment." >&2
    exit 1
  fi
  docker run --rm --network none --read-only --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,src=$state_dir,dst=$state_dir" "$image" init
fi

cat > "$config_dir/runtime.env" <<EOF
${env_prefix}_IMAGE=$image
${env_prefix}_LOG_GROUP=$log_group
AWS_REGION=$region
AWS_DEFAULT_REGION=$region
${env_prefix}_MAIL_TRANSPORT=ses
${env_prefix}_MAIL_FROM=$mail_from
${env_prefix}_MODERATION_DIR=$state_dir
EOF
chmod 0600 "$config_dir/runtime.env"

cat > "/etc/systemd/system/$service_name.service" <<EOF
[Unit]
Description=Reported-content moderation service ($service_name)
Requires=docker.service
After=docker.service network-online.target
Wants=network-online.target
RequiresMountsFor=$state_dir

[Service]
Type=simple
EnvironmentFile=$config_dir/runtime.env
ExecStartPre=/usr/bin/mountpoint -q $state_dir
ExecStartPre=/usr/bin/test -f $state_dir/state.json
ExecStartPre=-/usr/bin/docker rm -f $service_name
ExecStart=/usr/bin/docker run --name $service_name --read-only --cap-drop ALL --security-opt no-new-privileges --pids-limit 256 --tmpfs /tmp:rw,noexec,nosuid,size=128m --env AWS_REGION --env AWS_DEFAULT_REGION --env ${env_prefix}_MAIL_TRANSPORT --env ${env_prefix}_MAIL_FROM --env ${env_prefix}_MODERATION_DIR --mount type=bind,src=$state_dir,dst=$state_dir --log-driver awslogs --log-opt awslogs-region=\${AWS_REGION} --log-opt awslogs-group=\${${env_prefix}_LOG_GROUP} --log-opt awslogs-stream=service \${${env_prefix}_IMAGE} serve
ExecStop=/usr/bin/docker stop --time 30 $service_name
Restart=always
RestartSec=10
TimeoutStopSec=45

[Install]
WantedBy=multi-user.target
EOF
systemctl daemon-reload
systemctl enable --now "$service_name.service"
systemctl is-active "$service_name.service"
# Print only public identity/status; never print or copy state.json.
docker run --rm --network none --read-only --cap-drop ALL --security-opt no-new-privileges \
  --mount "type=bind,src=$state_dir,dst=$state_dir,readonly" "$image" bans
