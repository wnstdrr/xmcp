#!/usr/bin/env bash
# Print the JDK, build tool and target release of the project in the current directory.
set -uo pipefail
if command -v java >/dev/null 2>&1; then
  echo "jdk: $(java -version 2>&1 | head -1)"
else
  echo "jdk: not found on PATH"
fi
if [[ -f pom.xml ]]; then
  tool=maven; [[ -x mvnw ]] && tool="maven (./mvnw)"
  rel=$(grep -oE '<(maven\.compiler\.release|release|maven\.compiler\.source)>[^<]+' pom.xml | head -1 | sed 's/.*>//')
elif compgen -G 'build.gradle*' >/dev/null; then
  tool=gradle; [[ -x gradlew ]] && tool="gradle (./gradlew)"
  rel=$(grep -hoE '(languageVersion[^0-9]*|sourceCompatibility[^0-9]*)[0-9]+' build.gradle* | grep -oE '[0-9]+$' | head -1)
else
  tool="none found"; rel=""
fi
echo "build: $tool"
echo "release: ${rel:-not set}"
