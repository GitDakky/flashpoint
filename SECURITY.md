# Security boundaries

Core 0.2.0 targets reviewed workloads in a single trust domain. [Deployment and recovery](docs/production.md). Never expose the dashboard or legacy API publicly. Use dedicated runners, private networks, unique credentials and [mutual TLS](engine/TLS.md). Docker and containerd sockets are privileged. Use GitHub private vulnerability reporting where enabled or contact the [maintainer](https://github.com/GitDakky) privately. Never post secrets or sensitive details in issues.
