#!/usr/bin/env bash
# scripts/label_gcp_resources.sh — Backfill environment & tier GCP labels for Cloud Billing cost attribution.
#
# Labels applied:
#   environment = prod | non-prod | shared
#   tier        = prod | dev | preview | shared
#
# Classification rules (matching Our Places naming conventions):
#   - Names ending in -prod or -main           -> environment=prod,     tier=prod
#   - Names ending in -dev                     -> environment=non-prod, tier=dev
#   - Shared infra (terraform-state, GAR repo) -> environment=shared,   tier=shared
#   - All other branch/preview resources       -> environment=non-prod, tier=preview
#
# Defaults to dry-run mode. Pass --apply to mutate live GCP resources.
# In GCP Cloud Billing -> Reports, set "Group by: Label -> environment" (or "tier").

set -euo pipefail

APPLY=false
PROJECT_ID=""
REGION="us-central1"
ONLY=""

UPDATED=0
SKIPPED=0
FAILED=0

show_help() {
  cat <<'EOF'
Usage: scripts/label_gcp_resources.sh [OPTIONS]

Backfill `environment` and `tier` labels across live GCP resources in a project
for Cloud Billing cost attribution (prod vs non-prod).

Options:
  --apply              Apply label updates (default is dry-run)
  --project ID         GCP project ID (default: active gcloud project)
  --region REGION      Cloud Run / Artifact Registry region (default: us-central1)
  --only TYPE          Limit to one resource type:
                       run | jobs | sql | gcs | pubsub | secrets | gar
  -h, --help           Show this help message

Examples:
  # Preview all label changes without modifying anything
  scripts/label_gcp_resources.sh

  # Apply labels to all supported resources
  scripts/label_gcp_resources.sh --apply

  # Preview only Cloud SQL and GCS buckets
  scripts/label_gcp_resources.sh --only sql
  scripts/label_gcp_resources.sh --only gcs
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --apply)
      APPLY=true
      shift
      ;;
    --project)
      PROJECT_ID="${2:?--project requires a value}"
      shift 2
      ;;
    --region)
      REGION="${2:?--region requires a value}"
      shift 2
      ;;
    --only)
      ONLY="${2:?--only requires a value}"
      shift 2
      ;;
    -h|--help)
      show_help
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      show_help >&2
      exit 1
      ;;
  esac
done

if [[ -z "$PROJECT_ID" ]]; then
  PROJECT_ID="$(gcloud config get-value project 2>/dev/null || true)"
fi

if [[ -z "$PROJECT_ID" || "$PROJECT_ID" == "(unset)" ]]; then
  echo "Error: No GCP project configured. Pass --project <ID> or run 'gcloud config set project <ID>'." >&2
  exit 1
fi

for cmd in gcloud jq; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "Error: Required tool '$cmd' not found in PATH." >&2
    exit 1
  fi
done

should_run() {
  [[ -z "$ONLY" || "$ONLY" == "$1" ]]
}

# Sets global WANT_ENV and WANT_TIER based on resource name and kind.
classify_resource() {
  local name="$1"
  local kind="$2"

  if [[ "$kind" == "gar" ]] || [[ "$name" == *terraform-state* ]] || [[ "$name" == *-tfstate* ]]; then
    WANT_ENV="shared"
    WANT_TIER="shared"
  elif [[ "$name" == *-prod || "$name" == *-main ]]; then
    WANT_ENV="prod"
    WANT_TIER="prod"
  elif [[ "$name" == *-dev ]]; then
    WANT_ENV="non-prod"
    WANT_TIER="dev"
  else
    WANT_ENV="non-prod"
    WANT_TIER="preview"
  fi
}

apply_or_preview() {
  local kind="$1"
  local name="$2"
  local cur_env="$3"
  local cur_tier="$4"
  shift 4

  classify_resource "$name" "$kind"

  if [[ "$cur_env" == "$WANT_ENV" && "$cur_tier" == "$WANT_TIER" ]]; then
    printf '  [skip]   %-8s %-45s (environment=%s, tier=%s)\n' "$kind" "$name" "$WANT_ENV" "$WANT_TIER"
    SKIPPED=$((SKIPPED + 1))
    return 0
  fi

  local labels="environment=${WANT_ENV},tier=${WANT_TIER}"
  if [[ "$APPLY" == true ]]; then
    printf '  [update] %-8s %-45s -> %s\n' "$kind" "$name" "$labels"
    if "$@" --update-labels="$labels" >/dev/null; then
      UPDATED=$((UPDATED + 1))
    else
      printf '  [FAIL]   %-8s %-45s\n' "$kind" "$name" >&2
      FAILED=$((FAILED + 1))
    fi
  else
    printf '  [plan]   %-8s %-45s (%s/%s -> %s/%s)\n' \
      "$kind" "$name" "${cur_env:-<none>}" "${cur_tier:-<none>}" "$WANT_ENV" "$WANT_TIER"
    UPDATED=$((UPDATED + 1))
  fi
}

echo "Project: $PROJECT_ID | Region: $REGION | Mode: $([[ "$APPLY" == true ]] && echo "APPLY" || echo "DRY-RUN")"
echo ""

# 1. Cloud Run Services
if should_run "run"; then
  echo "==> Cloud Run Services"
  while IFS=$'\t' read -r name cur_env cur_tier; do
    [[ -z "$name" ]] && continue
    apply_or_preview "run" "$name" "$cur_env" "$cur_tier" \
      gcloud run services update "$name" --region="$REGION" --project="$PROJECT_ID" --quiet
  done < <(
    gcloud run services list --region="$REGION" --project="$PROJECT_ID" --format=json \
      | jq -r '.[] | [.metadata.name, (.metadata.labels.environment // ""), (.metadata.labels.tier // "")] | @tsv'
  )
fi

# 2. Cloud Run Jobs
if should_run "jobs"; then
  echo "==> Cloud Run Jobs"
  while IFS=$'\t' read -r name cur_env cur_tier; do
    [[ -z "$name" ]] && continue
    apply_or_preview "jobs" "$name" "$cur_env" "$cur_tier" \
      gcloud run jobs update "$name" --region="$REGION" --project="$PROJECT_ID" --quiet
  done < <(
    gcloud run jobs list --region="$REGION" --project="$PROJECT_ID" --format=json \
      | jq -r '.[] | [.metadata.name, (.metadata.labels.environment // ""), (.metadata.labels.tier // "")] | @tsv'
  )
fi

# 3. Cloud SQL Instances
if should_run "sql"; then
  echo "==> Cloud SQL Instances"
  while IFS=$'\t' read -r name cur_env cur_tier; do
    [[ -z "$name" ]] && continue
    apply_or_preview "sql" "$name" "$cur_env" "$cur_tier" \
      gcloud beta sql instances patch "$name" --project="$PROJECT_ID" --quiet
  done < <(
    gcloud sql instances list --project="$PROJECT_ID" --format=json \
      | jq -r '.[] | [.name, (.settings.userLabels.environment // ""), (.settings.userLabels.tier // "")] | @tsv'
  )
fi

# 4. Cloud Storage Buckets
if should_run "gcs"; then
  echo "==> Cloud Storage Buckets"
  while IFS=$'\t' read -r name cur_env cur_tier; do
    [[ -z "$name" ]] && continue
    apply_or_preview "gcs" "$name" "$cur_env" "$cur_tier" \
      gcloud storage buckets update "gs://$name" --project="$PROJECT_ID"
  done < <(
    gcloud storage buckets list --project="$PROJECT_ID" --format=json \
      | jq -r '.[] | [.name, (.labels.environment // ""), (.labels.tier // "")] | @tsv'
  )
fi

# 5. Pub/Sub Topics & Subscriptions
if should_run "pubsub"; then
  echo "==> Pub/Sub Topics"
  while IFS=$'\t' read -r full_name cur_env cur_tier; do
    [[ -z "$full_name" ]] && continue
    name="${full_name##*/}"
    apply_or_preview "topic" "$name" "$cur_env" "$cur_tier" \
      gcloud pubsub topics update "$name" --project="$PROJECT_ID"
  done < <(
    gcloud pubsub topics list --project="$PROJECT_ID" --format=json \
      | jq -r '.[] | [.name, (.labels.environment // ""), (.labels.tier // "")] | @tsv'
  )

  echo "==> Pub/Sub Subscriptions"
  while IFS=$'\t' read -r full_name cur_env cur_tier; do
    [[ -z "$full_name" ]] && continue
    name="${full_name##*/}"
    apply_or_preview "sub" "$name" "$cur_env" "$cur_tier" \
      gcloud pubsub subscriptions update "$name" --project="$PROJECT_ID"
  done < <(
    gcloud pubsub subscriptions list --project="$PROJECT_ID" --format=json \
      | jq -r '.[] | [.name, (.labels.environment // ""), (.labels.tier // "")] | @tsv'
  )
fi

# 6. Secret Manager Secrets
if should_run "secrets"; then
  echo "==> Secret Manager Secrets"
  while IFS=$'\t' read -r full_name cur_env cur_tier; do
    [[ -z "$full_name" ]] && continue
    name="${full_name##*/}"
    apply_or_preview "secret" "$name" "$cur_env" "$cur_tier" \
      gcloud secrets update "$name" --project="$PROJECT_ID"
  done < <(
    gcloud secrets list --project="$PROJECT_ID" --format=json \
      | jq -r '.[] | [.name, (.labels.environment // ""), (.labels.tier // "")] | @tsv'
  )
fi

# 7. Artifact Registry Repositories
if should_run "gar"; then
  echo "==> Artifact Registry Repositories"
  while IFS=$'\t' read -r full_name cur_env cur_tier; do
    [[ -z "$full_name" ]] && continue
    # Format: projects/<proj>/locations/<loc>/repositories/<name>
    name="${full_name##*/}"
    loc="$(echo "$full_name" | awk -F'/' '{print $4}')"
    apply_or_preview "gar" "$name" "$cur_env" "$cur_tier" \
      gcloud artifacts repositories update "$name" --location="$loc" --project="$PROJECT_ID"
  done < <(
    gcloud artifacts repositories list --project="$PROJECT_ID" --format=json \
      | jq -r '.[] | [.name, (.labels.environment // ""), (.labels.tier // "")] | @tsv'
  )
fi

echo ""
if [[ "$APPLY" == true ]]; then
  echo "Done: updated=$UPDATED skipped=$SKIPPED failed=$FAILED"
else
  echo "Dry-run complete: would_update=$UPDATED skipped=$SKIPPED (re-run with --apply to execute)"
fi

[[ "$FAILED" -eq 0 ]]
