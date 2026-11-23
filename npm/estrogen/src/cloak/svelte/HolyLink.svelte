<script lang="ts">
	import type { Snippet } from 'svelte';
	import '../elements.js';
	import { linkElementProps, type CloakLinkProps } from '../props.js';

	let { href, hrefCipher, target, children }: CloakLinkProps & { children?: Snippet } = $props();
	const attrs = $derived(linkElementProps({ href, hrefCipher, target }));
</script>

<holy-link href={attrs.href} href-cipher={attrs['href-cipher']} {target}>
	{#if children}{@render children()}{/if}
</holy-link>
