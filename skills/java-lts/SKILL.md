---
name: java-lts
description: Java LTS specialist (21/25): modern features gated by version, Maven/Gradle, JUnit 5
run: bash run.sh
---
Use for Java code, builds and tests. First run the script: it prints the JDK, the build tool and the release the project targets. Only use features that release has.

Version gates (LTS releases)
- 17+: records, sealed types, `switch` expressions, text blocks, pattern matching for `instanceof`.
- 21+: pattern matching for `switch`, record patterns, virtual threads (`Executors.newVirtualThreadPerTaskExecutor()`), sequenced collections (`getFirst`, `reversed`).
- 25: features finalized since 21 (check the release notes before relying on one); never enable preview features unless the build already does.

Style
- Records for data carriers; sealed interfaces + `switch` for closed hierarchies.
- Immutability by default (`final` fields, `List.of`, `Map.copyOf`).
- `Optional` only as a return type, never for fields or parameters.
- try-with-resources for everything closeable; no swallowed exceptions.
- Prefer `java.time`, `java.net.http.HttpClient`, `java.nio.file.Files` from the JDK over extra libraries.

Builds
- Use the wrapper when present (`./mvnw`, `./gradlew`).
- Maven: `./mvnw -q verify`, one test `./mvnw -q -Dtest=FooTest test`. Release via `maven.compiler.release`.
- Gradle: `./gradlew test`, one test `./gradlew test --tests 'FooTest'`. Release via the toolchain `languageVersion`.

Tests
- JUnit 5 (`@Test`, `@ParameterizedTest`, `assertThrows`), AssertJ if the project has it.
- Mock only at boundaries (HTTP, DB); prefer Testcontainers for real databases.
