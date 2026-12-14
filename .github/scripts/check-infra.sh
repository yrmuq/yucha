#!/bin/sh
set -eu
find .github \( -name '*.yml' -o -name '*.yaml' \) -exec sh -ec '
    for file do yq eval "." "$file" >/dev/null; done
' sh '{}' +
find .github/scripts -name '*.sh' -exec sh -ec 'for file do sh -n "$file"; done' sh '{}' +
find .github/scripts -name '*.mjs' -exec sh -ec 'for file do node --check "$file"; done' sh '{}' +
