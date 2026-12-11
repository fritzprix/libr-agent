# Minimal container for the liblet end-to-end CI job (#3349).
# FROM ubuntu:26.04 (glibc 2.43) with only the packages the run needs:
#   - the base must match the builder's glibc: the liblet binary is compiled
#     on ubuntu-latest, which carries glibc 2.43; the previous ubuntu:24.04
#     runtime (glibc 2.39) failed with
#     "libm.so.6: version GLIBC_2.43 not found" (CI artifact
#     liblet-container-stderr). A runtime older than the builder can never
#     run the binary, so the base tracks the runner image;
#   - python3-minimal + ca-certificates (the mock server and TLS roots);
#   - libpython3-stdlib: python3-minimal ships without the json and
#     http.server stdlib modules (verified in-container:
#     ModuleNotFoundError: No module named 'json'); the meta package tracks
#     the release's Python version, unlike libpython3.12-stdlib;
#   - no extra shared libraries: `ldd /usr/local/bin/liblet` inside this
#     image reports nothing missing (verified with the release binary).
# Re-check after changing the feature set or the runner image:
#   docker build -t liblet-container scripts/liblet-container && \
#   docker run --rm --entrypoint ldd liblet-container /usr/local/bin/liblet
FROM ubuntu:26.04

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      python3-minimal libpython3-stdlib ca-certificates \
 && rm -rf /var/lib/apt/lists/*

COPY liblet /usr/local/bin/liblet
# The binary reaches the build context through actions/download-artifact,
# which drops the execute bit; restore it so run.sh can exec it.
RUN chmod 755 /usr/local/bin/liblet
COPY mock_openai.py /opt/liblet-container/mock_openai.py
COPY run.sh /opt/liblet-container/run.sh

ENV HOME=/root
ENTRYPOINT ["/opt/liblet-container/run.sh"]