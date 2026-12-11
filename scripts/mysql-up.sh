#!/usr/bin/env bash
# Starts one local MySQL server for the tests (Docker), with TLS certificates
# from scripts/test-certs.sh and tests/sql/init.sql loaded. Test-only
# credentials come from the environment; the defaults below are placeholders
# for a throwaway local container, not secrets.
#
#   MYSQL_IMAGE=mysql:8.4 MYSQL_PORT=33061 scripts/mysql-up.sh
#   MYSQL_IMAGE=mariadb:11.4 MYSQL_PORT=33062 MYSQL_CONTAINER=okkama-mariadb-test scripts/mysql-up.sh
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
IMAGE="${MYSQL_IMAGE:-mysql:8.4}"
NAME="${MYSQL_CONTAINER:-okkama-mysql-test}"
PORT="${MYSQL_PORT:-33061}"
ROOT_PASSWORD="${MYSQL_TEST_ROOT_PASSWORD:-root-test-only}"
PASSWORD="${MYSQL_TEST_PASSWORD:-okkama-test-only}"
"$ROOT/scripts/test-certs.sh" "$ROOT/.test/certs" >/dev/null
CLIENT=mysql
ROOT_VARIABLE=MYSQL_ROOT_PASSWORD
FILTER=(cat)
if [[ "$IMAGE" == *mariadb* ]]; then
    CLIENT=mariadb
    ROOT_VARIABLE=MARIADB_ROOT_PASSWORD
    # MariaDB has no utf8mb4_0900_ai_ci; it keeps its default utf8mb4 collation.
    FILTER=(sed "s/ COLLATE utf8mb4_0900_ai_ci//")
fi
if docker container inspect "$NAME" >/dev/null 2>&1; then
    docker start "$NAME" >/dev/null
else
    docker run -d --name "$NAME" -p "127.0.0.1:$PORT:3306" \
        --memory 1g --cpus 2 \
        -e "$ROOT_VARIABLE=$ROOT_PASSWORD" \
        -v "$ROOT/.test/certs:/etc/okkama-certs:ro" \
        "$IMAGE" \
        --ssl-ca=/etc/okkama-certs/ca.pem \
        --ssl-cert=/etc/okkama-certs/server-cert.pem \
        --ssl-key=/etc/okkama-certs/server-key.pem \
        --max-connections=60 >/dev/null
fi
for _ in $(seq 1 120); do
    if docker exec "$NAME" "$CLIENT" -uroot -p"$ROOT_PASSWORD" -h127.0.0.1 -e "SELECT 1" >/dev/null 2>&1; then
        break
    fi
    sleep 1
done
if ! docker exec "$NAME" "$CLIENT" -uroot -p"$ROOT_PASSWORD" -h127.0.0.1 -e "SELECT 1" >/dev/null 2>&1; then
    echo "MySQL did not start" >&2
    docker logs --tail 30 "$NAME" >&2
    exit 1
fi
if ! docker exec "$NAME" "$CLIENT" -uroot -p"$ROOT_PASSWORD" -N -e "SHOW DATABASES LIKE 'okkama_test'" 2>/dev/null | grep -q okkama_test; then
    sed "s/@PASSWORD@/$PASSWORD/g" "$ROOT/tests/sql/init.sql" | "${FILTER[@]}" \
        | docker exec -i "$NAME" "$CLIENT" -uroot -p"$ROOT_PASSWORD" 2>&1 | grep -v "Using a password" || true
fi
echo "MySQL $IMAGE on 127.0.0.1:$PORT (container $NAME)"
