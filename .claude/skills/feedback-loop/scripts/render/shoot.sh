#!/bin/bash
# shoot.sh <variant> <W> <H> '<spec json>'
cd @VFL_ROOT@/tools && SPEC="$4" node run.mjs "$1" spec.mjs "$2" "$3" 2>&1 | grep -v '^shot ' | head -${LINES_MAX:-30}
