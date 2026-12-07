#!/bin/bash
set -e

if [ -z "$1" ]; then
  echo "Usage: $0 <patch|minor|major|version>"
  exit 1
fi

# Check for clean git state
if [ -n "$(git status --porcelain)" ]; then
  echo "Error: Git working directory is not clean. Please commit your changes (including CHANGELOG.md) before releasing."
  exit 1
fi

echo ">>> Bumping version..."
NEW_VERSION=$(node scripts/bump-version.cjs "$1" | tail -n 1)
echo "New Version: $NEW_VERSION"

if ! awk -v ver="$NEW_VERSION" '
  $0 ~ "^## \\[" ver "\\]" { found=1; exit }
  END { exit found ? 0 : 1 }
' CHANGELOG.md; then
  echo "Error: Missing changelog section for [$NEW_VERSION] in CHANGELOG.md"
  echo "Please add a section like: ## [$NEW_VERSION] - YYYY-MM-DD"
  exit 1
fi

echo ">>> Syncing and verifying Cargo.lock..."
(cd src-tauri && cargo update -p libragent --offline)
node scripts/check-cargo-lock-version.cjs

echo ">>> Committing and Tagging..."
# Include CHANGELOG.md if it was modified
git add CHANGELOG.md README*.md src/README.md package.json src-tauri/Cargo.toml src-tauri/Cargo.lock src-tauri/tauri.conf.json aur/PKGBUILD snap/snapcraft.yaml
git commit -m "chore(release): bump to v$NEW_VERSION"
git tag "v$NEW_VERSION"

echo ">>> Pushing to GitHub..."
CURRENT_BRANCH=$(git rev-parse --abbrev-ref HEAD)
git push origin "$CURRENT_BRANCH"
git push origin "v$NEW_VERSION"

echo ">>> Triggered GitHub Action for Release..."
echo "The release artifacts (deb, AppImage, etc.) will be built and uploaded by GitHub Actions."
echo "The GitHub release stays in draft until the release workflow succeeds and publishes it."
echo "Release notes will be automatically extracted from CHANGELOG.md by GitHub Actions."

echo ">>> Release v$NEW_VERSION completed successfully!"
echo ""
echo "Note: Snapcraft build is handled by GitHub Actions."
echo "      To build snap locally: cd snap && snapcraft"
