#!/usr/bin/env bash
# Ask for a version to be let into winget: a pull request to Microsoft's list,
# from the fork of whoever $GH_TOKEN is, which is made if there is none. One still
# waiting to be let in is brought up to this version instead.
#   distribution/winget/submit.sh VERSION FOLDER
# FOLDER has the manifests, filled in.
set -euo pipefail

version=$1 folder=$2
list=microsoft/winget-pkgs
id=TitoBouzout.Murci
branch=$id-$version
me=$(gh api user --jq .login)
fork=$me/winget-pkgs
# Answered at once when it is there already.
gh api -X POST "repos/$list/forks" -F default_branch_only=true > /dev/null
for _ in $(seq 30); do
  gh api "repos/$fork" > /dev/null 2>&1 && break
  sleep 5
done
gh repo sync "$fork" --source "$list" --branch master > /dev/null

if gh api "repos/$list/contents/manifests/t/TitoBouzout/Murci/$version" > /dev/null 2>&1; then
  echo "winget has $version"
  exit 0
fi
waiting=$(gh pr list --repo "$list" --author "$me" --state open --limit 100 --json number,headRefName \
  --jq "map(select(.headRefName | startswith(\"$id-\"))) | min_by(.number).number // empty")
head=$(gh api "repos/$fork/git/ref/heads/master" --jq .object.sha)
parents=("$head")
if [ -n "$waiting" ]; then
  branch=$(gh api "repos/$list/pulls/$waiting" --jq .head.ref)
  # On top of what it has, so nothing is forced; the files are master's and these.
  parents=("$(gh api "repos/$fork/git/ref/heads/$branch" --jq .object.sha)" "$head")
fi
entries=()
for file in "$folder"/$id*.yaml; do
  blob=$(gh api -X POST "repos/$fork/git/blobs" -f encoding=base64 -f content="$(base64 -w0 "$file")" --jq .sha)
  entries+=("$(jq -n --arg path "manifests/t/TitoBouzout/Murci/$version/$(basename "$file")" --arg sha "$blob" '{path: $path, mode: "100644", type: "blob", sha: $sha}')")
done
tree=$(printf '%s\n' "${entries[@]}" | jq -s --arg base "$head" '{base_tree: $base, tree: .}' | gh api -X POST "repos/$fork/git/trees" --input - --jq .sha)
commit=$(jq -n --arg message "$id version $version" --arg tree "$tree" '{message: $message, tree: $tree, parents: $ARGS.positional}' --args "${parents[@]}" |
  gh api -X POST "repos/$fork/git/commits" --input - --jq .sha)
title="$id version $version"
body="Murci $version, from its author: https://github.com/titoBouzout/murci/releases/tag/v$version"
if [ -n "$waiting" ]; then
  gh api -X PATCH "repos/$fork/git/refs/heads/$branch" -f sha="$commit" > /dev/null
  gh api -X PATCH "repos/$list/pulls/$waiting" -f title="$title" -f body="$body" --jq .html_url
  exit 0
fi
gh api -X POST "repos/$fork/git/refs" -f ref="refs/heads/$branch" -f sha="$commit" > /dev/null
gh pr create --repo "$list" --head "$me:$branch" --base master --title "$title" --body "$body"
