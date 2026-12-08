GENTS ?= gents

include scenarios.mk
CORE_PACKS := $(sort $(notdir $(patsubst %/manifest.json,%,$(wildcard packs/core/*/manifest.json))))
EXPERIMENTAL_PACKS := $(sort $(notdir $(patsubst %/manifest.json,%,$(wildcard packs/experimental/*/manifest.json))))
PACKS := $(sort $(CORE_PACKS) $(EXPERIMENTAL_PACKS))

# The pinned Gents proofs package holds the TLA+ tools; `lake build` fetches it.
PROOFS_DIR := proofs
TLA_CHECK := $(PROOFS_DIR)/.lake/packages/proofs/crates/gents/proofs/tla/scripts/tla_check.py
TLA_LAYOUT := --tla-dir $(PROOFS_DIR)/tla --repo-root . --proofs-dir $(PROOFS_DIR) \
	--schema $(PROOFS_DIR)/families.schema.json --no-workspace-crates
# macOS links Lean executables with the system compiler; lakefile.lean names
# the toolchain's libraries for it.
ifeq ($(shell uname -s),Darwin)
LAKE_ENV := LEAN_CC=/usr/bin/clang
endif

.DEFAULT_GOAL := help

.PHONY: help test test-core test-experimental list proofs proofs-regen $(addprefix test-,$(PACKS))

help:
	@echo "make test               Run every pack's suite"
	@echo "make test-core          Run the suites of packs/core"
	@echo "make test-experimental  Run the suites of packs/experimental"
	@echo "make test-<pack>        Run one pack's suite"
	@echo "make list               List the packs by tier"
	@echo "make proofs             Build the Lean models and check the TLA+ specs (proofs/)"
	@echo "make proofs-regen       Rewrite proofs/families.schema.json from the Lean contract"
	@echo "GENTS=<path>            Use this gents binary (default: gents on PATH)"
	@echo
	@echo "Scenarios (need a model endpoint; see each pack's README):"
	@echo "make maintain MAINTENANCE_ROOT=<repo>   repo_maintenance"
	@echo "make defend DEFENDING_ROOT=<repo>       defending_code"
	@echo "make scan SCAN_ROOT=<repo>              security_scan"
	@echo "make live LIVE_PACK=<pack> [LIVE_ENDPOINT=<url>]  live model run of scenarios/<pack>_live"
	@echo "make defend-page GENTS_ROOT=<gents>     live campaign visualizer for make defend (needs a gents checkout)"

list:
	@printf 'core/%s\n' $(CORE_PACKS)
	@printf 'experimental/%s\n' $(EXPERIMENTAL_PACKS)

# Runs the suite of every named pack directory, even after a failure, then
# fails naming the packs that did.
define run_suites
	@failed=""; for dir in $(1); do \
		GENTS="$(GENTS)" scripts/test-pack.sh $$dir || failed="$$failed $$(basename $$dir)"; \
	done; \
	test -z "$$failed" || { echo "failed:$$failed" >&2; exit 1; }
endef

test:
	$(call run_suites,$(addprefix packs/core/,$(CORE_PACKS)) $(addprefix packs/experimental/,$(EXPERIMENTAL_PACKS)))

test-core:
	$(call run_suites,$(addprefix packs/core/,$(CORE_PACKS)))

test-experimental:
	$(call run_suites,$(addprefix packs/experimental/,$(EXPERIMENTAL_PACKS)))

$(addprefix test-,$(CORE_PACKS)): test-%:
	GENTS="$(GENTS)" scripts/test-pack.sh packs/core/$*

$(addprefix test-,$(EXPERIMENTAL_PACKS)): test-%:
	GENTS="$(GENTS)" scripts/test-pack.sh packs/experimental/$*

# The Lean models build with no sorry, admit, axiom or native_decide (the words
# are refused in comments too), the contract program runs and matches the
# checked-in family schema, and every TLA+ configuration reports the result its
# header states.
proofs:
	cd $(PROOFS_DIR) && $(LAKE_ENV) lake build
	@if grep -rnE '(^|[^[:alnum:]_])(sorry|admit|axiom|native_decide)([^[:alnum:]_]|$$)' --include='*.lean' $(PROOFS_DIR)/Packs $(PROOFS_DIR)/Packs.lean; then \
		echo "A model under $(PROOFS_DIR)/ uses sorry, admit, axiom or native_decide." >&2; exit 1; \
	fi
	cd $(PROOFS_DIR) && $(LAKE_ENV) lake exe contracts | python3 scripts/families_schema.py --check
	python3 $(TLA_CHECK) check-headers $(TLA_LAYOUT)
	python3 $(TLA_CHECK) run --all $(TLA_LAYOUT)

proofs-regen:
	cd $(PROOFS_DIR) && $(LAKE_ENV) lake build
	cd $(PROOFS_DIR) && $(LAKE_ENV) lake exe contracts | python3 scripts/families_schema.py
