/* The graph link, the first of tools/build-device.sh's two. Every function
   stays in .code, which may run past module 0's code length here, and each
   overlay's entry table sits apart in the window. tools/overlay_link.py
   reads this link's map and relocations and writes the overlays.ld of the
   final link. This ELF is never packed. */
__neo_graph_link = 1;
__code_room = 0x100000;

SECTIONS
{
    .overlay_tables :
    {
        KEEP(*(.overlay.*))
    } > OVERLAY_WINDOW
}
