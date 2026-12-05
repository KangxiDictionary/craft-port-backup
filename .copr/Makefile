SHELL := /bin/bash
.PHONY: srpm

srpm:
	dnf -y install rpm-build cargo rust tar gzip
	set -euo pipefail; \
	VER=$$(sed -n 's/^Version:[[:space:]]*//p' packaging/rpm/craft-port.spec | head -n1); \
	WORK=$$(mktemp -d); \
	trap 'rm -rf "$$WORK"' EXIT; \
	mkdir -p "$$WORK/craft-port-$$VER"; \
	tar --exclude=.git --exclude=target --exclude=.cargo --exclude=.ci-cache -cf - . | \
		tar -xf - -C "$$WORK/craft-port-$$VER"; \
	mkdir -p "$$WORK/craft-port-$$VER/.cargo"; \
	(cd "$$WORK/craft-port-$$VER" && cargo vendor --locked vendor > .cargo/config.toml); \
	printf '\n[net]\noffline = true\n' >> "$$WORK/craft-port-$$VER/.cargo/config.toml"; \
	tar -C "$$WORK" -czf "$$WORK/craft-port-$$VER.tar.gz" "craft-port-$$VER"; \
	rpmbuild -bs packaging/rpm/craft-port.spec \
		--define "_sourcedir $$WORK" \
		--define "_srcrpmdir $(outdir)"