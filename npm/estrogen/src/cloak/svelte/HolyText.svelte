<script lang="ts">
	import '../elements.js';
	import { textElementProps, type CloakTextProps } from '../props.js';

	let { text = '', ciphertext, ellipsis = false, revealForBots = false }: CloakTextProps = $props();
	const result = $derived(textElementProps({ text, ciphertext, ellipsis, revealForBots }));
</script>

<holy-text
	ciphertext={result.attributes.ciphertext}
	ellipsis={result.attributes.ellipsis}
	reveal-for-bots={result.attributes['reveal-for-bots']}
>{result.placeholder}</holy-text>
