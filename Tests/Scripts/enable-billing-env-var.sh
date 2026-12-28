# This script replcaes BILLING_ENABLED in config.env to true
# This is used to enable billing for the tests

# OneUptime Cloud's settings (billing, plans, analytics, marketplaces) and the
# tests' are in config.cloud.example.env, not config.example.env (#12851), so a
# config.env made from config.example.env has none of them. Add each one
# config.env does not set yet, as config.cloud.example.env ships it; a setting
# config.env already has keeps its value.
CLOUD_TEMPLATE="config.cloud.example.env"

if [ -f "$CLOUD_TEMPLATE" ]; then
  added=0

  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      "" | "#"*) continue ;;
    esac

    name="${line%%=*}"

    if ! grep -q "^${name}=" config.env; then
      if [ "$added" -eq 0 ]; then
        printf '\n# OneUptime Cloud and the tests: from %s\n' "$CLOUD_TEMPLATE" >> config.env
      fi

      printf '%s\n' "$line" >> config.env
      added=$((added + 1))
    fi
  done < "$CLOUD_TEMPLATE"
fi

# Replace BILLING_ENABLED in config.env to true
sed -i 's/BILLING_ENABLED=false/BILLING_ENABLED=true/g' config.env

# Billing being on used to be the only thing switching Google Tag Manager on, so
# turning it on here reported every scripted registration as a real sign_up
# conversion in the production container - the key-events trigger matches on the
# event name with no hostname condition, and GA4 data filters are not applied
# retroactively. Turn the container off for the suite. Both workflows that force
# billing on call this script, so fixing it here covers both.
sed -i 's/^GOOGLE_TAG_MANAGER_ENABLED=.*/GOOGLE_TAG_MANAGER_ENABLED=false/g' config.env
