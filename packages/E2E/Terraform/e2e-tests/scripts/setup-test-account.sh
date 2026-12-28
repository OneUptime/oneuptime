#!/bin/bash
set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TEST_DIR="$(dirname "$SCRIPT_DIR")"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../../../.." && pwd)"
ONEUPTIME_URL="${ONEUPTIME_URL:-http://localhost}"

# A new server creates its first account, its admin, only for a sign-up that
# holds its setup token (#12837). This sign-up carries it, so it works on a
# fresh stack as on one that has accounts, which ignores it:
# ONEUPTIME_SETUP_TOKEN from the environment, or else from the config.env the
# stack was started with (ONEUPTIME_CONFIG_ENV, or the repository's).
SETUP_TOKEN="${ONEUPTIME_SETUP_TOKEN:-}"
CONFIG_ENV="${ONEUPTIME_CONFIG_ENV:-$REPO_ROOT/config.env}"
if [ -z "$SETUP_TOKEN" ] && [ -f "$CONFIG_ENV" ]; then
    SETUP_TOKEN=$(grep -E '^[[:space:]]*(export[[:space:]]+)?ONEUPTIME_SETUP_TOKEN[[:space:]]*=' "$CONFIG_ENV" | tail -n 1 | cut -d '=' -f 2- | tr -d '\r' | sed -E "s/^[[:space:]]+//; s/[[:space:]]+$//; s/^\"(.*)\"$/\\1/; s/^'(.*)'$/\\1/" || true)
fi
# config.example.env's placeholder is never a server's token.
case "$SETUP_TOKEN" in
    *please-change-this* | secret) SETUP_TOKEN="" ;;
esac

# Generate unique test values
TIMESTAMP=$(date +%s)
TEST_EMAIL="terraform-test-${TIMESTAMP}@test.oneuptime.com"
TEST_PASSWORD="TestPassword123!"
TEST_NAME="Terraform E2E Test User"

# Session cookies are written to a temp file, never into the repo checkout.
COOKIE_JAR=$(mktemp -t oneuptime-e2e-cookies.XXXXXX)
trap 'rm -f "$COOKIE_JAR"' EXIT

echo "=== Setting up test account ==="
echo "Email: $TEST_EMAIL"

# Step 1: Register a new user
echo "Step 1: Registering new user..."
SIGNUP_BODY=$(jq -n \
    --arg email "$TEST_EMAIL" \
    --arg password "$TEST_PASSWORD" \
    --arg name "$TEST_NAME" \
    --arg setupToken "$SETUP_TOKEN" \
    '{
        data: {
            email: {_type: "Email", value: $email},
            password: {_type: "HashedString", value: $password},
            name: {_type: "Name", value: $name},
            companyName: "Terraform E2E Test Company",
            companyPhoneNumber: {_type: "Phone", value: "+15551234567"}
        },
        miscDataProps: (if $setupToken == "" then {} else {setupToken: $setupToken} end)
    }')
SIGNUP_RESPONSE=$(curl -sf -X POST "${ONEUPTIME_URL}/api/identity/signup" \
    -H "Content-Type: application/json" \
    -d "$SIGNUP_BODY")

echo "User registered successfully"

# Step 2: Login to get session
echo "Step 2: Logging in..."
LOGIN_RESPONSE=$(curl -sf -X POST "${ONEUPTIME_URL}/api/identity/login" \
    -H "Content-Type: application/json" \
    -c "$COOKIE_JAR" \
    -d "{
        \"data\": {
            \"email\": {\"_type\": \"Email\", \"value\": \"$TEST_EMAIL\"},
            \"password\": {\"_type\": \"HashedString\", \"value\": \"$TEST_PASSWORD\"}
        }
    }")

COOKIES="-b $COOKIE_JAR"
echo "Login successful"

# Step 3: Get or create project. Signup provisions a default project
# asynchronously, so poll for it instead of racing it with a fixed sleep.
echo "Step 3: Fetching project..."
PROJECT_ID=""
for _attempt in $(seq 1 30); do
    PROJECT_RESPONSE=$(curl -s -X POST "${ONEUPTIME_URL}/api/project/get-list" \
        -H "Content-Type: application/json" \
        $COOKIES \
        -d "{
            \"query\": {},
            \"select\": {\"_id\": true, \"name\": true},
            \"limit\": 1
        }" || true)

    PROJECT_ID=$(echo "$PROJECT_RESPONSE" | jq -r '.data[0]._id // empty' 2>/dev/null || true)
    if [ -n "$PROJECT_ID" ]; then
        break
    fi
    sleep 2
done

if [ -z "$PROJECT_ID" ]; then
    echo "No auto-provisioned project after polling — creating one..."
    PROJECT_CREATE=$(curl -sf -X POST "${ONEUPTIME_URL}/api/project" \
        -H "Content-Type: application/json" \
        $COOKIES \
        -d "{
            \"data\": {
                \"name\": \"Terraform E2E Test Project\"
            }
        }")
    PROJECT_ID=$(echo "$PROJECT_CREATE" | jq -r '.data._id // ._id')
fi

if [ -z "$PROJECT_ID" ] || [ "$PROJECT_ID" = "null" ]; then
    echo "ERROR: Could not obtain a project id"
    exit 1
fi

echo "Project ID: $PROJECT_ID"

# Step 4: Create API Key
echo "Step 4: Creating API key..."
EXPIRES_AT=$(date -d "+1 year" -u +"%Y-%m-%dT%H:%M:%S.000Z" 2>/dev/null || \
             date -v+1y -u +"%Y-%m-%dT%H:%M:%S.000Z")

API_KEY_RESPONSE=$(curl -sf -X POST "${ONEUPTIME_URL}/api/api-key" \
    -H "Content-Type: application/json" \
    -H "projectid: $PROJECT_ID" \
    $COOKIES \
    -d "{
        \"data\": {
            \"name\": \"Terraform E2E Test API Key\",
            \"description\": \"API Key for Terraform E2E Tests\",
            \"expiresAt\": \"$EXPIRES_AT\",
            \"projectId\": \"$PROJECT_ID\"
        }
    }")

API_KEY_ID=$(echo "$API_KEY_RESPONSE" | jq -r '.data._id // ._id')
# Extract the value from the ObjectID object (apiKey is returned as {_type: "ObjectID", value: "..."})
API_KEY=$(echo "$API_KEY_RESPONSE" | jq -r '(.data.apiKey.value // .apiKey.value) // (.data.apiKey // .apiKey)')

echo "API Key ID: $API_KEY_ID"
echo "API Key: $API_KEY"

# Step 5: Add ProjectOwner permission
echo "Step 5: Adding ProjectOwner permission..."
PERMISSION_RESPONSE=$(curl -sf -X POST "${ONEUPTIME_URL}/api/api-key-permission" \
    -H "Content-Type: application/json" \
    -H "projectid: $PROJECT_ID" \
    $COOKIES \
    -d "{
        \"data\": {
            \"apiKeyId\": \"$API_KEY_ID\",
            \"projectId\": \"$PROJECT_ID\",
            \"permission\": \"ProjectOwner\",
            \"isBlockPermission\": false
        }
    }")

echo "Permission added"

# Step 6: Write environment file
echo "Step 6: Writing test environment..."
cat > "$TEST_DIR/test-env.sh" << EOF
#!/bin/bash
export ONEUPTIME_URL="$ONEUPTIME_URL"
export ONEUPTIME_API_KEY="$API_KEY"
export TF_VAR_api_key="$API_KEY"
export TF_VAR_project_id="$PROJECT_ID"
export TF_VAR_oneuptime_url="$ONEUPTIME_URL"
export TF_VAR_test_user_email="$TEST_EMAIL"
EOF

chmod +x "$TEST_DIR/test-env.sh"

echo ""
echo "=== Setup Complete ==="
echo "ONEUPTIME_URL: $ONEUPTIME_URL"
echo "PROJECT_ID: $PROJECT_ID"
echo "API_KEY: $API_KEY"
