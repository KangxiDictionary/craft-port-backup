SHELL := /bin/bash
.PHONY: srpm

srpm:
	dnf -y install rpm-build cargo rust tar gzip
	set -euo pipefail; \
	VER=$$(sed -n 's/^Version:[[:space:]]*//p' packaging/rpm/adwaita-craft-launcher.spec | head -n1); \
	WORK=$$(mktemp -d); \
	trap 'rm -rf "$$WORK"' EXIT; \
	mkdir -p "$$WORK/acl-$$VER"; \
	tar --exclude=.git --exclude=target --exclude=.cargo --exclude=.ci-cache -cf - . | \
		tar -xf - -C "$$WORK/acl-$$VER"; \
	mkdir -p "$$WORK/acl-$$VER/.cargo"; \
	(cd "$$WORK/acl-$$VER" && cargo vendor --locked vendor > .cargo/config.toml); \
	printf '\n[net]\noffline = true\n' >> "$$WORK/acl-$$VER/.cargo/config.toml"; \
	tar -C "$$WORK" -czf "$$WORK/acl-$$VER.tar.gz" "acl-$$VER"; \
	rpmbuild -bs packaging/rpm/adwaita-craft-launcher.spec \
		--define "_sourcedir $$WORK" \
		--define "_srcrpmdir $(outdir)"