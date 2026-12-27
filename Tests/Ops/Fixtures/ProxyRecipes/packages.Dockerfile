# The proxies a Linux distribution ships, for ProxyRecipes.test.js: the guide's
# commands are for a server that has them from its packages.
ARG DISTRIBUTION
FROM ${DISTRIBUTION}
RUN apt-get update \
  && apt-get install -y --no-install-recommends apache2 haproxy nginx \
  && rm -rf /var/lib/apt/lists/* \
  && printf '#!/bin/sh\nexec "$@"\n' > /usr/local/bin/sudo \
  && chmod +x /usr/local/bin/sudo
