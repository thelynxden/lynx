public class Main {
    static final class Item {
        final int value;
        Item(int value) { this.value = value; }
    }

    static final class Slot {
        Item item;
        Slot(Item item) { this.item = item; }
    }

    public static void main(String[] args) {
        int count = 200000;
        Slot[] slots = new Slot[count];
        for (int i = 0; i < count; i++) slots[i] = new Slot(new Item(i));
        long seed = 42, sum = 0;
        for (int i = 0; i < 1000000; i++) {
            seed = (seed * 1103515245 + 12345) % 2147483648L;
            Slot slot = slots[(int) (seed % count)];
            sum += slot.item.value;
            slot.item = new Item(i);
        }
        System.out.println(sum);
    }
}
