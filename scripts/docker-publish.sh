#!/usr/bin/env bash
# Build and publish the NetChronicle server and frontend images to Docker Hub.
#
#   ./scripts/docker-publish.sh
#   DOCKERHUB_USER=myuser VERSION=0.3.1 ./scripts/docker-publish.sh
#
# Requires `docker login` to be completed before running.
set -euo pipefail

cd "$(dirname "$0")/.."

DOCKERHUB_USER="${DOCKERHUB_USER:-zhuyanxi}"
VERSION="${VERSION:-0.4.0}"
SERVER="${DOCKERHUB_USER}/netchronicle-server"
FRONTEND="${DOCKERHUB_USER}/netchronicle-frontend"

echo "Building ${SERVER}:${VERSION} and ${FRONTEND}:${VERSION}"
docker build --target backend -t "${SERVER}:${VERSION}" -t "${SERVER}:latest" .
docker build --target console -t "${FRONTEND}:${VERSION}" -t "${FRONTEND}:latest" .

echo "Pushing ${SERVER}:${VERSION} and ${FRONTEND}:${VERSION}"
docker push "${SERVER}:${VERSION}"
docker push "${SERVER}:latest"
docker push "${FRONTEND}:${VERSION}"
docker push "${FRONTEND}:latest"

echo "Published ${SERVER}:${VERSION} and ${FRONTEND}:${VERSION}"
